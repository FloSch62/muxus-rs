//! The terminal emulator: the engine (rio-vt, see [`crate::engine`]) behind the Muxus stream
//! filter, with the behaviour Muxus configures xterm.js for — Unicode 11 widths, ED2 scrolling the
//! screen into the scrollback (`scrollOnEraseInDisplay`), OSC 52 writes without reads,
//! shell-integration marks and current-directory tracking, kitty keyboard and graphics, and
//! xterm's window-size reports.
//!
//! The emulator is UI-free: feed it output with [`Emulator::write`], read what it wants to tell the
//! session and the app with [`Emulator::take_events`], and paint it through the [`TextBuffer`] and
//! [`Emulator::styled_line`] views.

use std::collections::HashMap;

use crate::buffer::{CellText, TextBuffer};
use crate::color::{Rgba, parse_css_color};
use crate::color_stack::ColorStack;
use crate::engine::{CELL_BYTES, Colors, Core, LineMap, js_fixed};
use crate::filter::{CharsetChange, Query, Segment, StreamFilter};
use crate::mouse::{MouseEncoding, MouseProtocol};
use crate::osc52::{Osc52Action, handle_osc52};
use crate::palette::{ResolvedPalette, TerminalTheme};
use crate::program_status::{
    PROGRAM_STATUS_OSC, PROGRAM_STATUS_QUERY_REPLY, ProgramStatusReport, ProgramStatusSignal,
    parse_program_status,
};
use crate::shell_integration::{CommandMarkerHost, CommandTracker, CwdTracker};
use crate::style::{ColorOverrides, EffectiveColors, SPECIAL_COLORS, StyledCell};

/// What the emulator tells its owner after processing output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmulatorEvent {
    /// Bytes the terminal answers the program with (device reports, color and clipboard queries).
    /// They go back to the same transport and are never mirrored to other sessions.
    Reply(Vec<u8>),
    /// The window title changed (OSC 0/2).
    TitleChanged(String),
    Bell,
    /// The shell reported a new working directory (OSC 7, or OSC 133/633 `P;Cwd=`).
    CwdChanged(String),
    /// A program wrote the clipboard through OSC 52 (only when allowed).
    ClipboardWrite(String),
    /// A program reported its status (OSC 7501, only while shown), or a prompt or reset ended
    /// what programs reported.
    ProgramStatus(ProgramStatusSignal),
}

/// The cursor shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// The cursor as it should be painted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    /// Buffer line (scrollback first).
    pub line: usize,
    pub col: usize,
    pub visible: bool,
    /// The program's choice (DECSCUSR); `None` follows the preference.
    pub shape: Option<CursorShape>,
    /// The program's blink choice; `None` follows the preference.
    pub blink: Option<bool>,
}

/// A picture the terminal shows, the pictures kitty's protocol was sent, the protocols, and
/// what a cell shows of a picture: see [`Emulator::pictures`] and [`Emulator::picture_tiles`].
pub use crate::engine::{
    KittyData as KittyPicture, PictureData as Picture, Protocol as PictureProtocol,
    TileData as PictureTile,
};

/// The image storage of the visible tab, in MB (`ACTIVE_IMAGE_STORAGE_MB` in
/// `TerminalViewImpl.tsx`).
/// The xterm.js the Electron app ships (`@xterm/xterm`'s `Version.ts`), which XTVERSION names.
const XTERM_VERSION: &str = "6.1.0-beta.340";
pub const ACTIVE_IMAGE_STORAGE_MB: f64 = 64.0;
/// The image storage of a tab in the background, in MB.
pub const BACKGROUND_IMAGE_STORAGE_MB: f64 = 16.0;
/// Memory for rows new to the scrollback that one write should make the engine take at most
/// (see [`Emulator::new_rows_per_write`]): 32 pages of 4 KiB.
const NEW_ROW_BYTES: usize = 128 * 1024;
/// The fewest rows [`Emulator::new_rows_per_write`] names, however wide the terminal.
const MIN_NEW_ROWS: usize = 16;

/// Pixels a storage limit in MB holds (4 bytes a pixel; the addon accepts 0.5 MB to 1 GB).
fn image_pixel_limit(megabytes: f64) -> usize {
    (megabytes.clamp(0.5, 1000.0) / 4.0 * 1_000_000.0) as usize
}

/// The rows of the screen whose cells changed, see [`Emulator::take_changed_rows`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangedRows {
    /// More than single rows: a scroll, a resize, the other screen, a picture.
    All,
    /// These rows of the screen, the first one 0; none of them when nothing changed.
    Rows(Vec<usize>),
}

/// Settings a terminal is created with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmulatorConfig {
    pub cols: u16,
    pub rows: u16,
    /// Lines of scrollback.
    pub scrollback: usize,
}

impl Default for EmulatorConfig {
    fn default() -> Self {
        Self {
            cols: 80,
            rows: 24,
            scrollback: 10_000,
        }
    }
}

/// Marks for shell-integration commands, by absolute line.
struct Marks<'a> {
    absolute_cursor_line: u64,
    first_absolute_line: u64,
    failed: &'a mut Vec<u64>,
}

impl CommandMarkerHost for Marks<'_> {
    type Marker = u64;

    fn register_marker(&mut self) -> Option<u64> {
        Some(self.absolute_cursor_line)
    }

    fn is_marker_disposed(&self, marker: &u64) -> bool {
        *marker < self.first_absolute_line
    }

    fn dispose_marker(&mut self, _marker: u64) {}

    fn mark_failed_command(&mut self, marker: u64) {
        if !self.failed.contains(&marker) {
            self.failed.push(marker);
        }
    }
}

/// One terminal.
pub struct Emulator {
    core: Core,
    filter: StreamFilter,
    events: Vec<EmulatorEvent>,
    cwd: CwdTracker,
    commands: CommandTracker<u64>,
    failed_commands: Vec<u64>,
    mouse_protocol: MouseProtocol,
    mouse_encoding: MouseEncoding,
    cursor_shape: Option<CursorShape>,
    cursor_blink: Option<bool>,
    /// The cursor the user chose (xterm.js's options `cursorStyle` and `cursorBlink`).
    cursor_options: (CursorShape, bool),
    /// `CSI ? 2031 h`: a program is told when the colors change.
    color_scheme_updates: bool,
    overrides: ColorOverrides,
    /// What XTPUSHCOLORS saved of `overrides`.
    color_stack: ColorStack,
    palette: ResolvedPalette,
    theme: TerminalTheme,
    allow_osc52_write: bool,
    /// Program status (OSC 7501) is shown: reports are passed on and the query is answered.
    program_status: bool,
    /// Whether what programs ask of the terminal goes unanswered (see `set_replies_muted`).
    replies_muted: bool,
    /// Lines the viewport is scrolled up from the bottom.
    display_offset: usize,
    /// Cell size in logical pixels, for the pixel-size reports.
    cell_size: (f64, f64),
    title: String,
    /// DECSCNM: the screen is shown in reverse video.
    reverse_video: bool,
    /// Whether the terminal has the keyboard focus, as its owner said last.
    focused: bool,
    scrollback_limit: usize,
    /// How many lines will have been trimmed once none of the rows the scrollback held when
    /// it was last packed is left (see `new_rows_per_write`).
    packed_until: u64,
    /// A received LF also returns to the start of the line (a host's implicit CR).
    implicit_cr: bool,
    /// Pixels the stored images may hold (the image addon's `storageLimit`).
    image_pixel_limit: usize,
    /// Lines somebody wants to find again (xterm's markers), by absolute line and by the
    /// screen they are on: a full-screen program has lines of its own.
    markers: HashMap<u64, (u64, bool)>,
    next_marker: u64,
}

impl std::fmt::Debug for Emulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Emulator")
            .field("cols", &self.cols())
            .field("rows", &self.rows())
            .finish_non_exhaustive()
    }
}

/// xterm.js reads a write in pieces of this many bytes (its `MAX_PARSEBUFFER_LENGTH`), and a
/// few things go by where a piece ends: a control sequence that begins right there is read by
/// the table of its parser and not in one go (see the stream filter's `Entry`).
const MAX_READ: usize = 131_072;

impl Emulator {
    pub fn new(config: EmulatorConfig, theme: &TerminalTheme) -> Self {
        let cell_size = (8.0, 17.0);
        let core = Core::new(
            usize::from(config.cols.max(2)),
            usize::from(config.rows.max(1)),
            config.scrollback,
            cell_size,
        );
        Self {
            core,
            filter: StreamFilter::new(),
            events: Vec::new(),
            cwd: CwdTracker::new(),
            commands: CommandTracker::new(),
            failed_commands: Vec::new(),
            mouse_protocol: MouseProtocol::None,
            mouse_encoding: MouseEncoding::Default,
            cursor_shape: None,
            cursor_blink: None,
            cursor_options: (CursorShape::Block, true),
            color_scheme_updates: false,
            overrides: ColorOverrides::default(),
            color_stack: ColorStack::default(),
            palette: ResolvedPalette::new(theme),
            theme: theme.clone(),
            allow_osc52_write: true,
            program_status: true,
            replies_muted: false,
            display_offset: 0,
            cell_size,
            title: String::new(),
            reverse_video: false,
            focused: false,
            scrollback_limit: config.scrollback,
            packed_until: 0,
            implicit_cr: false,
            image_pixel_limit: image_pixel_limit(ACTIVE_IMAGE_STORAGE_MB),
            markers: HashMap::new(),
            next_marker: 0,
        }
    }

    /// The palette entry in effect: the theme's, or what a program set with OSC 4.
    fn palette_color(&self, index: u8) -> Rgba {
        self.overrides
            .palette
            .get(&index)
            .copied()
            .unwrap_or(self.palette.ansi[usize::from(index)])
    }

    // ---- configuration -------------------------------------------------------------------

    pub fn set_theme(&mut self, theme: &TerminalTheme) {
        if &self.theme == theme {
            return;
        }
        self.theme = theme.clone();
        self.palette = ResolvedPalette::new(theme);
        self.colors_changed();
    }

    /// The cursor the user chose. xterm.js answers DECRQM 12 and DECRQSS `SP q` with these
    /// options, whatever DECSCUSR chose, and `CSI ? 12 h` and `l` change nothing (they would
    /// with its `quirks.allowSetCursorBlink`, which Muxus leaves off).
    pub fn set_cursor_options(&mut self, shape: CursorShape, blink: bool) {
        self.cursor_options = (shape, blink);
    }

    /// `CSI ? 997 ; 1 n` for colors that are dark and `2` for light ones, as
    /// `CoreBrowserTerminal._reportColorScheme` tells them apart: by which of the background
    /// and the foreground is the darker.
    fn color_scheme_report(&self) -> String {
        let colors = self.colors();
        let dark = colors.background.relative_luminance() < colors.foreground.relative_luminance();
        format!("\x1b[?997;{}n", if dark { 1 } else { 2 })
    }

    /// A color was set, by the theme or by a program. xterm.js takes each for a change
    /// (`ThemeService.modifyColors`) and tells a program that asked with `CSI ? 2031 h`.
    fn colors_changed(&mut self) {
        if self.color_scheme_updates {
            self.reply(self.color_scheme_report());
        }
    }

    pub fn theme(&self) -> &TerminalTheme {
        &self.theme
    }

    /// The theme colors in effect, with what programs set through OSC 10/11/12.
    pub fn colors(&self) -> EffectiveColors {
        EffectiveColors::new(&self.palette, &self.overrides)
    }

    /// Whether programs may write the clipboard through OSC 52 (reads are never allowed).
    pub fn set_allow_osc52_write(&mut self, allow: bool) {
        self.allow_osc52_write = allow;
    }

    /// A host's implicit CR, xterm.js `convertEol`: a received LF also returns to the start of
    /// the line. It is the terminal's LNM mode, so a device can still switch it with CSI 20 h/l.
    pub fn set_implicit_cr(&mut self, on: bool) {
        self.implicit_cr = on;
        self.apply_implicit_cr();
    }

    fn apply_implicit_cr(&mut self) {
        if self.core.line_feed_new_line() != self.implicit_cr {
            self.core.process(if self.implicit_cr {
                b"\x1b[20h"
            } else {
                b"\x1b[20l"
            });
        }
    }

    /// Whether OSC 7501 reports are passed on and its support query answered. Off, the
    /// terminal does not claim the protocol at all.
    pub fn set_program_status(&mut self, enabled: bool) {
        self.program_status = enabled;
    }

    /// Keep this terminal from answering a program's questions to it (`muteTerminalReplies`
    /// of `client/src/terminal/rex-replies.ts`).
    ///
    /// A server that keeps a terminal holds the one the program really talks to, and answers
    /// what the program asks: which terminal it is, where the cursor stands, which colors and
    /// modes are set, whether a picture arrived. The questions still pass through the output
    /// this window draws, and would be answered a second time, as input the program never
    /// expected. Muted, they are read and nothing is answered; what only sets something
    /// works as ever, and so does what the person types and clicks, which is no reply.
    pub fn set_replies_muted(&mut self, muted: bool) {
        self.replies_muted = muted;
    }

    /// The cell size in logical pixels, for CSI 14/16 t reports and pictures: what xterm.js's
    /// renderer has as its CSS cell, the cell in pixels of the display over the pixel ratio,
    /// which need not be whole. A picture takes `ceil(pixels / cell)` rows and columns.
    pub fn set_cell_size(&mut self, width: f64, height: f64) {
        self.cell_size = (width, height);
        self.core.set_cell_size(width, height);
    }

    pub fn cell_size(&self) -> (f64, f64) {
        self.cell_size
    }

    /// The pixels of the display for one logical pixel. The size of the text area in logical
    /// pixels is counted from the cell in the display's pixels, as xterm.js's renderer does.
    pub fn set_pixel_ratio(&mut self, ratio: f64) {
        self.core.set_pixel_ratio(ratio);
    }

    /// The size of the text area in logical pixels, whole ones (xterm.js's `css.canvas`):
    /// what CSI 14 t reports, and what a picture sized in percent is measured by.
    pub fn canvas_size(&self) -> (f64, f64) {
        self.core.canvas_size()
    }

    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    /// Change the scrollback size of the running terminal (xterm's `options.scrollback`). A
    /// smaller size drops the oldest lines as trimming does, so absolute line numbers hold.
    pub fn set_scrollback_limit(&mut self, lines: usize) {
        if lines == self.scrollback_limit {
            return;
        }
        let before = self.lines_trimmed();
        self.scrollback_limit = lines;
        self.core.set_scrollback_limit(lines);
        self.after_change(before);
    }

    /// How much image data the terminal keeps, in MB (the image addon's `storageLimit`:
    /// 4 bytes a pixel). The oldest images go first when new ones need the room, and when the
    /// limit shrinks.
    pub fn set_image_storage_limit(&mut self, megabytes: f64) {
        let limit = image_pixel_limit(megabytes);
        if limit == self.image_pixel_limit {
            return;
        }
        self.image_pixel_limit = limit;
        self.core.enforce_image_limit(limit);
    }

    /// The image storage limit in MB.
    pub fn image_storage_limit(&self) -> f64 {
        self.image_pixel_limit as f64 * 4.0 / 1_000_000.0
    }

    /// Image data held, in MB (the image addon's `storageUsage`).
    pub fn image_storage_usage(&self) -> f64 {
        self.core.stored_image_pixels() as f64 * 4.0 / 1_000_000.0
    }

    // ---- geometry ------------------------------------------------------------------------

    pub fn cols(&self) -> usize {
        self.core.size().0
    }

    pub fn rows(&self) -> usize {
        self.core.size().1
    }

    /// Resize the terminal as xterm.js resizes its buffer (`Buffer.resize`): the screen and the
    /// scrollback reflow as one, the cursor stays on its line, and the viewport moves by xterm's
    /// rules (at the bottom it stays there; scrolled back it keeps its index, one line up for
    /// every row the screen gains while the cursor sits on the last line).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let (cols, rows) = (usize::from(cols.max(2)), usize::from(rows.max(1)));
        if (cols, rows) == self.core.size() {
            return;
        }
        let before = self.lines_trimmed();
        let alternate = self.core.is_alt_screen();
        // The screen behind a full-screen program is rewrapped as well, and what is marked
        // on its lines follows them there too, as xterm.js's markers do.
        let resized = self.core.resize(cols, rows, self.viewport_top(), true);
        if let Some(lines) = &resized.lines {
            self.follow_reflow(lines);
        }
        if !alternate {
            self.display_offset = self.scrollback_len().saturating_sub(resized.viewport_top);
        }
        self.after_change(before);
    }

    /// The buffer was resized: what the emulator marks on lines follows them, as xterm's
    /// markers do. Marks on a line that went away (a row emptied by joining a wrapped line, or a
    /// line trimmed off the top) are disposed.
    fn follow_reflow(&mut self, lines: &LineMap) {
        self.failed_commands = self
            .failed_commands
            .iter()
            .filter_map(|line| lines.follow(*line))
            .collect();
        self.failed_commands.dedup();
        self.commands.map_marker(|line| lines.follow(*line));
        // The alternate screen is not reflowed, and its lines count on their own.
        self.markers.retain(
            |_, (line, alternate)| match (*alternate, lines.follow(*line)) {
                (true, _) => true,
                (false, Some(moved)) => {
                    *line = moved;
                    true
                }
                (false, None) => false,
            },
        );
    }

    // ---- input ---------------------------------------------------------------------------

    /// Process program output.
    pub fn write(&mut self, data: &[u8]) {
        if data.len() <= MAX_READ {
            return self.write_piece(data);
        }
        data.chunks(MAX_READ)
            .for_each(|piece| self.write_piece(piece));
    }

    /// One write, as long as xterm.js reads at once.
    fn write_piece(&mut self, data: &[u8]) {
        let before = self.lines_trimmed() + self.scrollback_len() as u64;
        // A run of text does not go on from one write to the next.
        self.core.end_run();
        self.filter.mind_runs(self.core.minds_runs());
        let segments = if self.filter.passes(data) {
            self.core.process_plain(data);
            Vec::new()
        } else {
            self.filter.feed(data)
        };
        for segment in segments {
            match segment {
                Segment::Bytes(bytes) => self.core.process(&bytes),
                Segment::RunEnds => self.core.end_run(),
                Segment::Touch => self.core.touch(),
                Segment::RowsDown(count) => self.core.rows_down(count),
                Segment::Osc { code, data } => self.handle_osc(code, &data),
                // ED 2. On the normal screen the screen's lines scroll into the scrollback
                // instead of being blanked (xterm.js's `scrollOnEraseInDisplay`), so a shell
                // that clears on login cannot destroy restored history.
                Segment::EraseDisplay => self.core.erase_display(),
                Segment::Unjoined(character) => self.core.unjoined(character),
                Segment::Repeat(count) => self.core.repeat(count),
                Segment::Charset(CharsetChange::Designate { slot, set }) => {
                    self.core.designate_charset(slot, set);
                }
                Segment::Charset(CharsetChange::Shift(level)) => self.core.shift_charset(level),
                Segment::Charset(CharsetChange::Default) => self.core.default_charset(),
                Segment::ShiftColumns { count, left } => self.core.shift_columns(count, left),
                Segment::Reset { hard } => {
                    if !hard {
                        // DECSTR: the cursor's style is the configured one again.
                        self.core.soft_reset();
                        self.cursor_shape = None;
                        self.cursor_blink = None;
                        self.color_scheme_updates = false;
                    }
                    if hard && self.implicit_cr {
                        // The option outlives a reset, as xterm.js's does.
                        self.apply_implicit_cr();
                    }
                    if hard {
                        // RIS clears what programs reported.
                        self.events
                            .push(EmulatorEvent::ProgramStatus(ProgramStatusSignal::Reset));
                        self.mouse_protocol = MouseProtocol::None;
                        self.mouse_encoding = MouseEncoding::Default;
                        self.cursor_shape = None;
                        self.cursor_blink = None;
                        self.color_scheme_updates = false;
                        self.overrides = ColorOverrides::default();
                        self.color_stack = ColorStack::default();
                        self.reverse_video = false;
                        self.core.after_reset();
                    }
                }
                Segment::PrivateModes { modes, set } => self.private_modes(&modes, set),
                Segment::CursorStyle(style) => self.cursor_style(style),
                Segment::WindowOp(params) => self.window_op(&params),
                Segment::PushColors(params) => self.push_colors(&params),
                Segment::PopColors(params) => self.pop_colors(&params),
                Segment::ReportColors => self.reply(self.color_stack.report()),
                Segment::CursorSaved => self.core.cursor_saved(),
                Segment::CursorRestored => self.core.cursor_restored(),
                Segment::Erase { above: false } => self.core.erase_below(),
                Segment::Erase { above: true } => self.core.erase_above(),
                Segment::BackTab(count) => self.core.back_tab(count),
                Segment::Overline(on) => self.core.set_overline(on),
                Segment::PictureBytes(bytes) => self.picture_bytes(&bytes),
                Segment::Graphics(params) => self.core.graphics_attributes(&params),
                // The engine's reader has seen the end of the string itself.
                Segment::Picture(_) => {}
                Segment::ScrollUp {
                    count,
                    at_cursor: false,
                } => self.core.scroll_up(count),
                Segment::ScrollUp {
                    count,
                    at_cursor: true,
                } => self.core.delete_lines(count),
                Segment::Query(query) => self.answer(query),
            }
        }
        if !self.filter.joins() {
            self.core.forget_printed();
        }
        self.collect_core_events();
        // A viewport scrolled back stays on its lines while output arrives (xterm's
        // isUserScrolling); at the bottom it follows the output.
        let after = self.lines_trimmed() + self.scrollback_len() as u64;
        if self.display_offset > 0 && after > before {
            self.display_offset += (after - before) as usize;
        }
        self.display_offset = self.display_offset.min(self.scrollback_len());
        self.core.enforce_image_limit(self.image_pixel_limit);
    }

    /// A string that can carry a picture, or a piece of one. A Sixel picture fills what it
    /// leaves out with the colour under the pen, which is the theme's with what programs set.
    fn picture_bytes(&mut self, bytes: &[u8]) {
        let rgb = |color: Rgba| [color.r, color.g, color.b];
        let colors = self.colors();
        let (overrides, theme) = (&self.overrides, &self.palette);
        let entry = |index: u8| {
            let themed = theme.ansi[usize::from(index)];
            rgb(overrides.palette.get(&index).copied().unwrap_or(themed))
        };
        let colors = Colors {
            foreground: rgb(colors.foreground),
            background: rgb(colors.background),
            palette: &entry,
        };
        self.core.picture_bytes(bytes, &colors);
    }

    fn after_change(&mut self, _trimmed_before: u64) {
        self.display_offset = self.display_offset.min(self.scrollback_len());
        self.collect_core_events();
    }

    fn collect_core_events(&mut self) {
        self.core.settle();
        let replies = self.core.take_replies();
        if !replies.is_empty() && !self.replies_muted {
            self.events.push(EmulatorEvent::Reply(replies));
        }
        if self.core.title() != self.title {
            let title = self.core.title().to_string();
            self.title = title.clone();
            self.events.push(EmulatorEvent::TitleChanged(title));
        }
        if self.core.take_bell() {
            self.events.push(EmulatorEvent::Bell);
        }
    }

    /// Events produced since the last call, in order.
    pub fn take_events(&mut self) -> Vec<EmulatorEvent> {
        std::mem::take(&mut self.events)
    }

    fn reply(&mut self, data: impl Into<Vec<u8>>) {
        // Answers the engine queued for earlier sequences go first, so a program that fences
        // a query with DA1 reads the replies in the order it asked.
        let earlier = self.core.take_replies();
        if self.replies_muted {
            return;
        }
        if !earlier.is_empty() {
            self.events.push(EmulatorEvent::Reply(earlier));
        }
        self.events.push(EmulatorEvent::Reply(data.into()));
    }

    fn handle_osc(&mut self, code: u32, data: &str) {
        match code {
            7 => {
                let mut changed = None;
                self.cwd
                    .handle_file_uri(data, |cwd| changed = Some(cwd.to_string()));
                if let Some(cwd) = changed {
                    self.events.push(EmulatorEvent::CwdChanged(cwd));
                }
            }
            52 => match handle_osc52(data, self.allow_osc52_write) {
                Osc52Action::Write(text) => self.events.push(EmulatorEvent::ClipboardWrite(text)),
                Osc52Action::Reply(reply) => self.reply(reply),
                Osc52Action::Ignore => {}
            },
            133 | 633 => {
                // A new prompt means the foreground program ended; shell integration still
                // sees the same sequence.
                if data == "A" || data.starts_with("A;") {
                    self.events
                        .push(EmulatorEvent::ProgramStatus(ProgramStatusSignal::Prompt));
                }
                let line = self.absolute_cursor_line();
                let first = self.lines_trimmed();
                let mut marks = Marks {
                    absolute_cursor_line: line,
                    first_absolute_line: first,
                    failed: &mut self.failed_commands,
                };
                if !self.commands.handle(&mut marks, data) {
                    let mut changed = None;
                    self.cwd
                        .handle_property(data, |cwd| changed = Some(cwd.to_string()));
                    if let Some(cwd) = changed {
                        self.events.push(EmulatorEvent::CwdChanged(cwd));
                    }
                }
            }
            4 | 5 => self.palette_colors(code, data),
            104 | 105 => self.reset_palette_colors(code, data),
            10..=12 => self.dynamic_colors(code, data),
            // Back to the theme's colors; the engine's own reset would set fixed ones.
            110..=112 => {
                match code {
                    110 => self.overrides.foreground = None,
                    111 => self.overrides.background = None,
                    _ => self.overrides.cursor = None,
                }
                self.colors_changed();
            }
            PROGRAM_STATUS_OSC if self.program_status => match parse_program_status(data) {
                Some(ProgramStatusReport::Query) => self.reply(PROGRAM_STATUS_QUERY_REPLY),
                Some(report) => {
                    self.events
                        .push(EmulatorEvent::ProgramStatus(ProgramStatusSignal::Report(
                            report,
                        )))
                }
                None => {}
            },
            _ => {}
        }
    }

    /// OSC 10/11/12: set or query the default foreground, background and cursor colors. Several
    /// `;`-separated values address the following colors in turn, as in xterm.
    fn dynamic_colors(&mut self, code: u32, data: &str) {
        for (offset, value) in data.split(';').enumerate() {
            let slot = code + offset as u32;
            if slot > 12 {
                break;
            }
            if value == "?" {
                let colors = self.colors();
                let color = match slot {
                    10 => colors.foreground,
                    11 => colors.background,
                    _ => colors.cursor,
                };
                self.reply(color_report(&slot.to_string(), color));
            } else if let Some(color) = parse_x_color(value) {
                match slot {
                    10 => self.overrides.foreground = Some(color),
                    11 => self.overrides.background = Some(color),
                    _ => self.overrides.cursor = Some(color),
                }
                self.colors_changed();
            }
        }
    }

    /// The color at an xterm color index: a palette entry below 256, a special color above.
    /// An unset special color is the theme's foreground, as xterm's resources default to it.
    fn indexed_color(&self, index: u16) -> Rgba {
        match u8::try_from(index) {
            Ok(index) => self.palette_color(index),
            Err(_) => {
                self.overrides.special[usize::from(index - 256)].unwrap_or(self.palette.foreground)
            }
        }
    }

    /// Set (`Some`) or reset (`None`) the color at an xterm color index.
    fn set_indexed_color(&mut self, index: u16, color: Option<Rgba>) {
        match (u8::try_from(index), color) {
            (Ok(index), Some(color)) => {
                self.overrides.palette.insert(index, color);
            }
            (Ok(index), None) => {
                self.overrides.palette.remove(&index);
            }
            (Err(_), color) => self.overrides.special[usize::from(index - 256)] = color,
        }
    }

    /// OSC 4 and OSC 5: set or query palette entries (OSC 4: 0–255, and 256–260 for the special
    /// colors) or special colors (OSC 5: 0–4), given as `index;color` pairs (`?` queries), as in
    /// xterm. A pair with a bad index or color is skipped.
    fn palette_colors(&mut self, code: u32, data: &str) {
        let mut slots = data.split(';');
        while let (Some(number), Some(value)) = (slots.next(), slots.next()) {
            let Some(index) = color_index(code, number) else {
                continue;
            };
            if value == "?" {
                let color = self.indexed_color(index);
                let number = if code == 5 { index - 256 } else { index };
                self.reply(color_report(&format!("{code};{number}"), color));
            } else if let Some(color) = parse_x_color(value) {
                self.set_indexed_color(index, Some(color));
                if index < 256 {
                    self.colors_changed();
                }
            }
        }
    }

    /// OSC 104 and OSC 105: back to the theme's colors for the listed entries (numbered as in
    /// OSC 4 and OSC 5), or without a list for all of them: OSC 104 the palette and the special
    /// colors, as in xterm, OSC 105 the special colors.
    fn reset_palette_colors(&mut self, code: u32, data: &str) {
        if data.is_empty() {
            if code == 104 {
                self.overrides.palette.clear();
                self.colors_changed();
            }
            self.overrides.special = Default::default();
        } else {
            for index in data
                .split(';')
                .filter_map(|number| color_index(code, number))
            {
                self.set_indexed_color(index, None);
                if index < 256 {
                    self.colors_changed();
                }
            }
        }
    }

    /// XTPUSHCOLORS: save the OSC 4 and OSC 10/11/12 colors, once per parameter, as xterm does.
    fn push_colors(&mut self, params: &[u16]) {
        for &slot in params.iter().chain(params.is_empty().then_some(&0)) {
            self.color_stack.push(slot, &self.overrides);
        }
    }

    /// XTPOPCOLORS: bring back saved colors, once per parameter.
    fn pop_colors(&mut self, params: &[u16]) {
        for &slot in params.iter().chain(params.is_empty().then_some(&0)) {
            if let Some(colors) = self.color_stack.pop(slot) {
                self.overrides = colors;
            }
        }
    }

    fn private_modes(&mut self, modes: &[u16], set: bool) {
        for mode in modes {
            match (mode, set) {
                (9, true) => self.mouse_protocol = MouseProtocol::X10,
                (1000, true) => self.mouse_protocol = MouseProtocol::Vt200,
                (1002, true) => self.mouse_protocol = MouseProtocol::Drag,
                (1003, true) => self.mouse_protocol = MouseProtocol::Any,
                (9 | 1000 | 1002 | 1003, false) => self.mouse_protocol = MouseProtocol::None,
                (1006, true) => self.mouse_encoding = MouseEncoding::Sgr,
                (1016, true) => self.mouse_encoding = MouseEncoding::SgrPixels,
                (1006 | 1016, false) => self.mouse_encoding = MouseEncoding::Default,
                (47 | 1047 | 1049, _) => {
                    self.display_offset = 0;
                    match (mode, set) {
                        // The engine has `?1049` alone, which the program's bytes did.
                        (1049, true) => self.core.cursor_saved_for_alt(),
                        (1049, false) => {
                            // Leaving restores the cursor saved on entering.
                            self.core.cursor_restored();
                            self.core.left_alt_screen();
                        }
                        (_, true) => self.core.enter_alt_screen(),
                        (_, false) => self.core.leave_alt_screen(),
                    }
                }
                // The engine has no `?1048`: it is DECSC and DECRC.
                (1048, true) => {
                    self.core.process(b"\x1b7");
                    self.core.cursor_saved();
                }
                (1048, false) => {
                    self.core.process(b"\x1b8");
                    self.core.cursor_restored();
                }
                (5, _) => self.reverse_video = set,
                (2031, _) => self.color_scheme_updates = set,
                // xterm.js says whether it has the focus the moment a program asks for the
                // reports; the changes after that are the owner's to send.
                (1004, true) => self.reply(if self.focused { "\x1b[I" } else { "\x1b[O" }),
                // DECNKM, which the engine has as DECKPAM and DECKPNM alone.
                (66, true) => self.core.process(b"\x1b="),
                (66, false) => self.core.process(b"\x1b>"),
                _ => {}
            }
        }
    }

    /// Answer what xterm.js answers in the Electron app, so a program finds the same terminal
    /// in both: the engine would say it is Rio, with Rio's features.
    fn answer(&mut self, query: Query) {
        let reply = match query {
            // The image addon's: a VT220 with Sixel, national character sets and ANSI colors.
            Query::PrimaryAttributes => "\x1b[?62;4;9;22c".to_string(),
            Query::SecondaryAttributes => "\x1b[>0;276;0c".to_string(),
            Query::Version => format!("\x1bP>|xterm.js({XTERM_VERSION})\x1b\\"),
            Query::CursorPosition => {
                let row = self.core.cursor().row;
                format!("\x1b[?{};{}R", row + 1, self.core.cursor_x() + 1)
            }
            Query::ColorScheme => self.color_scheme_report(),
            Query::Mode { private, mode } => {
                let value = self.mode_report(private, mode);
                format!("\x1b[{}{mode};{value}$y", if private { "?" } else { "" })
            }
            // `InputHandler.requestStatusString`.
            Query::Status(setting) => {
                let value = match setting.as_str() {
                    "\"q" => Some(format!("{}\"q", u8::from(self.core.pen_protected()))),
                    "\"p" => Some("61;1\"p".to_string()),
                    "r" => {
                        let (top, bottom) = self.core.scroll_region();
                        Some(format!("{};{}r", top + 1, bottom + 1))
                    }
                    "m" => Some("0m".to_string()),
                    " q" => {
                        // The options, not what DECSCUSR chose (`requestStatusString`).
                        let (shape, blink) = self.cursor_options;
                        let style = match shape {
                            CursorShape::Block => 2,
                            CursorShape::Underline => 4,
                            CursorShape::Bar => 6,
                        };
                        Some(format!("{} q", style - u8::from(blink)))
                    }
                    _ => None,
                };
                match value {
                    Some(value) => format!("\x1bP1$r{value}\x1b\\"),
                    None => "\x1bP0$r\x1b\\".to_string(),
                }
            }
        };
        self.reply(reply);
    }

    /// DECRQM as xterm.js answers it (`InputHandler.requestMode`): 0 for a mode it does not
    /// know, 1 set, 2 reset, 3 and 4 set and reset for good. The engine knows other modes than
    /// xterm.js does, and the mouse modes and the screens are the emulator's.
    fn mode_report(&self, private: bool, mode: u32) -> u8 {
        let state = |set: bool| if set { 1 } else { 2 };
        if !private {
            return match mode {
                2 => 4,
                4 => state(self.core.insert_mode()),
                12 => 3,
                20 => state(self.core.line_feed_new_line()),
                _ => 0,
            };
        }
        match mode {
            1 => state(self.core.application_cursor()),
            6 => state(self.core.origin_mode()),
            7 => state(self.core.line_wrap()),
            8 => 3,
            9 => state(self.mouse_protocol == MouseProtocol::X10),
            // xterm.js's option, whatever DECSCUSR chose.
            12 => state(self.cursor_options.1),
            25 => state(self.core.cursor().visible),
            45 => state(self.core.reverse_wrap()),
            66 => state(self.core.application_keypad()),
            67 | 1005 | 1015 => 4,
            1000 => state(self.mouse_protocol == MouseProtocol::Vt200),
            1002 => state(self.mouse_protocol == MouseProtocol::Drag),
            1003 => state(self.mouse_protocol == MouseProtocol::Any),
            1004 => state(self.core.focus_reporting()),
            1006 => state(self.mouse_encoding == MouseEncoding::Sgr),
            1016 => state(self.mouse_encoding == MouseEncoding::SgrPixels),
            47 | 1047 | 1049 => state(self.core.is_alt_screen()),
            1048 => 1,
            2004 => state(self.core.bracketed_paste()),
            2026 => state(self.core.synchronized_update()),
            // 3 (132 columns) and 9001 (win32 input) are switched off in Muxus.
            _ => 0,
        }
    }

    fn cursor_style(&mut self, style: u16) {
        if style == 0 {
            // Back to the cursor the user chose (`setCursorStyle`).
            self.cursor_shape = None;
            self.cursor_blink = None;
            return;
        }
        self.cursor_shape = Some(match style {
            3 | 4 => CursorShape::Underline,
            5 | 6 => CursorShape::Bar,
            _ => CursorShape::Block,
        });
        self.cursor_blink = Some(style % 2 == 1);
    }

    /// XTWINOPS: xterm (as Muxus configures it) answers the size reports only.
    fn window_op(&mut self, params: &[u16]) {
        let (cols, rows) = self.core.size();
        match params.first().copied().unwrap_or(0) {
            // `CSI 14 ; 2 t` asks for the window, which xterm.js does not answer.
            14 if params.get(1) != Some(&2) => {
                let (width, height) = self.core.canvas_size();
                self.reply(format!("\x1b[4;{height};{width}t"));
            }
            // As xterm.js writes the cell: to the nearest whole pixel, a half going up.
            16 => {
                let (width, height) = self.cell_size;
                let (width, height) = (js_fixed(width, 0), js_fixed(height, 0));
                self.reply(format!("\x1b[6;{height};{width}t"));
            }
            18 => self.reply(format!("\x1b[8;{rows};{cols}t")),
            _ => {}
        }
    }

    // ---- state ---------------------------------------------------------------------------

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn cwd(&self) -> Option<&str> {
        self.cwd.current()
    }

    pub fn is_alt_screen(&self) -> bool {
        self.core.is_alt_screen()
    }

    pub fn application_cursor(&self) -> bool {
        self.core.application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.core.bracketed_paste()
    }

    /// Focus in/out reports (DECSET 1004).
    pub fn focus_reporting(&self) -> bool {
        self.core.focus_reporting()
    }

    /// Whether the terminal has the keyboard focus: what a program is told when it turns the
    /// focus reports on. Whoever owns the terminal sends the reports of the changes itself.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// The kitty keyboard flags the program negotiated.
    pub fn kitty_keyboard_flags(&self) -> u16 {
        self.core.kitty_keyboard_flags()
    }

    pub fn mouse_protocol(&self) -> MouseProtocol {
        self.mouse_protocol
    }

    pub fn mouse_encoding(&self) -> MouseEncoding {
        self.mouse_encoding
    }

    /// A synchronized update (`CSI ? 2026 h`) is open: the program is still putting the screen
    /// together, and what is drawn now may be half of it.
    pub fn synchronized_update(&self) -> bool {
        self.core.synchronized_update()
    }

    /// DECSCNM reverse video.
    pub fn reverse_video(&self) -> bool {
        self.reverse_video
    }

    pub fn cursor(&self) -> CursorState {
        let cursor = self.core.cursor();
        CursorState {
            line: self.scrollback_len() + cursor.row,
            col: cursor.col.min(self.cols().saturating_sub(1)),
            visible: cursor.visible,
            shape: self.cursor_shape,
            blink: self.cursor_blink,
        }
    }

    /// The cursor's column as xterm.js counts it (`buffer.cursorX`): the number of columns
    /// while the cursor waits at the end of a row to wrap, where [`Emulator::cursor`] has the
    /// last column.
    pub fn cursor_x(&self) -> usize {
        self.core.cursor_x()
    }

    // ---- lines and scrolling -------------------------------------------------------------

    pub fn scrollback_len(&self) -> usize {
        self.core.scrollback_len()
    }

    /// Pack rows of the scrollback into less memory, at most `blocks` blocks of 256 rows (a
    /// block takes well under a millisecond). Output leaves the rows it scrolled away as they
    /// were written, and reading a packed row (drawing it, searching, copying) unpacks its
    /// block; whoever owns the terminal calls this once it has rested, until it returns
    /// `false` (nothing left to pack). What can be read stays the same.
    pub fn compact_scrollback(&mut self, blocks: usize) -> bool {
        // Any row of the scrollback may be a packed one from here on.
        self.packed_until = self.lines_trimmed() + self.scrollback_len() as u64;
        self.core.compact_scrollback(blocks)
    }

    /// How many line feeds one write should carry at most while a row that scrolls into the
    /// scrollback costs the engine new memory; `None` while it costs none.
    ///
    /// rio-vt keeps a row as wide as the terminal, eight bytes a cell, in pages of 256 rows
    /// that it maps from the system, and the first write to each 4 KiB of them waits for the
    /// kernel to hand the memory over. That is the case while the scrollback fills (after the
    /// start and after a clear: two page faults per 4 KiB) and while the rows trimmed to make
    /// room are packed ones (after [`Emulator::compact_scrollback`], which gave their memory
    /// back: one page fault per 4 KiB). A full scrollback of rows as they were written hands
    /// the oldest row's memory to the newest and maps nothing. Short lines bring thousands of
    /// rows in one piece of output: 16 KiB of `seq` are 2 700 rows, which at 137 columns took
    /// 1 640 page faults and 4 to 9 ms in one write, where the same write into a full
    /// scrollback takes 0.3 ms. Whoever feeds the terminal cuts its writes after this many
    /// line feeds, which keeps the new rows of each to [`NEW_ROW_BYTES`].
    pub fn new_rows_per_write(&self) -> Option<usize> {
        if self.scrollback_limit == 0 || self.is_alt_screen() {
            return None;
        }
        let filling = self.scrollback_len() < self.scrollback_limit;
        let packed = self.lines_trimmed() < self.packed_until;
        (filling || packed).then(|| (NEW_ROW_BYTES / (self.cols() * CELL_BYTES)).max(MIN_NEW_ROWS))
    }

    /// Lines dropped from the top of the scrollback since the terminal started.
    /// A number that grows whenever the screen's or the scrollback's cells
    /// change (and when the cursor moves): a renderer that remembers it
    /// can tell that nothing it drew from the buffer changed.
    pub fn content_generation(&self) -> u64 {
        self.core.generation()
    }

    /// The rows of the screen whose cells changed since this was last asked; a row the
    /// cursor left or came to counts as changed. A program that redraws a full screen in
    /// place changes a few rows a write: whoever keeps what it built from the rows (the
    /// view, its painted cells) builds those again and keeps the others. One reader only:
    /// asking takes the answer away.
    pub fn take_changed_rows(&mut self) -> ChangedRows {
        match self.core.take_changed_rows() {
            Some(rows) => ChangedRows::Rows(rows),
            None => ChangedRows::All,
        }
    }

    pub fn lines_trimmed(&self) -> u64 {
        self.core.lines_trimmed()
    }

    /// The absolute number of a buffer line: stable while lines scroll and are trimmed.
    pub fn absolute_line(&self, line: usize) -> u64 {
        self.lines_trimmed() + line as u64
    }

    /// The buffer line of an absolute line, if it is still in the buffer.
    pub fn buffer_line(&self, absolute: u64) -> Option<usize> {
        let first = self.lines_trimmed();
        let line = absolute.checked_sub(first)? as usize;
        (line < self.length()).then_some(line)
    }

    fn absolute_cursor_line(&self) -> u64 {
        self.absolute_line(self.scrollback_len() + self.core.cursor().row)
    }

    /// Remember a buffer line (xterm's `registerMarker`): the marker stays with the line while
    /// the scrollback trims and while a resize wraps the lines anew.
    pub fn register_marker(&mut self, line: usize) -> u64 {
        self.next_marker += 1;
        self.markers.insert(
            self.next_marker,
            (self.absolute_line(line), self.is_alt_screen()),
        );
        self.next_marker
    }

    /// The buffer line a marker is on now. `None` once the line is gone (trimmed, cleared, or
    /// emptied when a resize joined it to the line above), and while the other screen is shown.
    pub fn marker_line(&self, marker: u64) -> Option<usize> {
        let (line, alternate) = *self.markers.get(&marker)?;
        if alternate != self.is_alt_screen() {
            return None;
        }
        self.buffer_line(line)
    }

    pub fn dispose_marker(&mut self, marker: u64) {
        self.markers.remove(&marker);
    }

    /// Lines the viewport is scrolled up from the bottom.
    pub fn display_offset(&self) -> usize {
        self.display_offset
    }

    /// The buffer line shown in the top row.
    pub fn viewport_top(&self) -> usize {
        self.scrollback_len() - self.display_offset
    }

    /// Scroll the viewport by `delta` lines (negative is up, into the scrollback).
    pub fn scroll_lines(&mut self, delta: isize) {
        let offset = self.display_offset as isize - delta;
        self.display_offset = offset.clamp(0, self.scrollback_len() as isize) as usize;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.display_offset = 0;
    }

    pub fn scroll_to_top(&mut self) {
        self.display_offset = self.scrollback_len();
    }

    /// Bring a buffer line into the top row (clamped).
    pub fn scroll_to_line(&mut self, line: usize) {
        let top = line.min(self.scrollback_len());
        self.display_offset = self.scrollback_len() - top;
    }

    /// The cells of a buffer line with their styles, for painting.
    pub fn styled_line(&self, line: usize) -> Option<Vec<StyledCell>> {
        self.core.styled_line(line)
    }

    /// The URL of an OSC 8 hyperlink.
    pub fn hyperlink_url(&self, id: u32) -> Option<String> {
        self.core.hyperlink_url(id)
    }

    /// Lines of commands that failed, as buffer lines (scrollbar marks).
    pub fn failed_command_lines(&self) -> Vec<usize> {
        self.failed_commands
            .iter()
            .filter_map(|line| self.buffer_line(*line))
            .collect()
    }

    // ---- pictures ------------------------------------------------------------------------
    //
    // A picture is cut into tiles of one cell each, as xterm.js's image addon keeps it: every
    // cell it covers shows one tile of it, text and all, and what moves or erases the cell
    // does the same to its tile. The picture itself is kept until the line its last row was
    // written on leaves the buffer or is erased, or until newer pictures need its room; the
    // cells that still name it show a placeholder then.

    /// The pictures the terminal holds, the oldest first, each with the line of its buffer its
    /// marker is on.
    pub fn pictures(&self) -> Vec<Picture> {
        self.core.pictures()
    }

    /// One of them.
    pub fn picture(&self, id: u64) -> Option<Picture> {
        self.core.picture(id)
    }

    /// Whether any cell can show a picture: none does before the first picture came.
    pub fn has_pictures(&self) -> bool {
        self.core.has_pictures()
    }

    /// The tiles in the cells of a buffer line, by column.
    pub fn picture_tiles(&self, line: usize) -> Vec<PictureTile> {
        self.core.picture_tiles(line)
    }

    /// The buffer lines that have tiles, with them.
    pub fn picture_lines(&self) -> Vec<(usize, Vec<PictureTile>)> {
        self.core.picture_lines()
    }

    /// The same for the primary screen's buffer while the alternate screen shows.
    pub fn hidden_picture_lines(&self) -> &[(usize, Vec<PictureTile>)] {
        self.core.hidden_picture_lines()
    }

    /// The pictures kitty's protocol was sent and still keeps, by id.
    pub fn kitty_pictures(&self) -> Vec<KittyPicture> {
        self.core.kitty_pictures()
    }

    // ---- whole-buffer operations ---------------------------------------------------------

    /// xterm's `clear()`: the cursor's line becomes the first line and everything else, the
    /// scrollback included, is cleared.
    pub fn clear(&mut self) {
        // xterm.js clears the buffer that shows, and the markers of that buffer with it.
        let shows = self.core.is_alt_screen();
        self.core.clear();
        if !shows {
            self.failed_commands.clear();
        }
        self.markers.retain(|_, (_, alternate)| *alternate != shows);
        self.display_offset = 0;
        self.collect_core_events();
    }

    /// Plain text of the scrollback and screen, trailing blank lines dropped, soft-wrapped rows
    /// joined, each line ending in a newline ("Copy all output", "Export as text", "Compare
    /// with…").
    pub fn buffer_text(&self) -> String {
        crate::buffer::buffer_text(self)
    }

    /// The last non-blank lines at or above the cursor — usually the prompt and the output just
    /// before it. The scan stops one screen up, so a freshly cleared terminal reads as empty.
    pub fn recent_lines(&self, count: usize) -> Vec<String> {
        let cursor_line = self.cursor().line as isize;
        let rows = self.rows() as isize;
        let mut lines = Vec::new();
        let mut y = cursor_line;
        while y >= 0 && y > cursor_line - rows && lines.len() < count {
            let text = crate::buffer::line_text(self, y as usize).unwrap_or_default();
            if !text.trim().is_empty() {
                lines.insert(0, text);
            }
            y -= 1;
        }
        lines
    }
}

/// An OSC color report, `OSC <ident> ; rgb:rrrr/gggg/bbbb ST`, as xterm writes it.
fn color_report(ident: &str, color: Rgba) -> String {
    let channel = |c: u8| format!("{c:02x}{c:02x}");
    format!(
        "\x1b]{ident};rgb:{}/{}/{}\x1b\\",
        channel(color.r),
        channel(color.g),
        channel(color.b)
    )
}

/// The xterm color index a number in OSC 4/104 (0 to 260) or OSC 5/105 (0 to 4, the special
/// colors after the 256 palette entries) names: decimal digits.
fn color_index(code: u32, text: &str) -> Option<u16> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let base = if matches!(code, 5 | 105) { 256 } else { 0 };
    let index = text.parse::<u16>().ok()?.checked_add(base)?;
    (usize::from(index) < 256 + SPECIAL_COLORS).then_some(index)
}

/// Parse an X11 color spec as OSC 4 and 10/11/12 take it: `rgb:r/g/b` (1–4 hex digits per
/// channel), `#rgb`-style hex, or a CSS color.
fn parse_x_color(value: &str) -> Option<Rgba> {
    if let Some(spec) = value.strip_prefix("rgb:") {
        let parts: Vec<&str> = spec.split('/').collect();
        if parts.len() != 3 {
            return None;
        }
        let channel = |part: &str| -> Option<u8> {
            if part.is_empty() || part.len() > 4 {
                return None;
            }
            let value = u32::from_str_radix(part, 16).ok()?;
            let max = (1u32 << (4 * part.len())) - 1;
            Some(((value * 255 + max / 2) / max) as u8)
        };
        return Some(Rgba::rgb(
            channel(parts[0])?,
            channel(parts[1])?,
            channel(parts[2])?,
        ));
    }
    parse_css_color(value).map(|c| c.with_alpha(255))
}

impl TextBuffer for Emulator {
    fn length(&self) -> usize {
        self.scrollback_len() + self.rows()
    }

    fn cols(&self) -> usize {
        Emulator::cols(self)
    }

    fn is_wrapped(&self, line: usize) -> bool {
        self.core.continues(line)
    }

    fn line_cells(&self, line: usize) -> Option<Vec<CellText>> {
        self.core.line_cells(line)
    }

    fn is_underlined(&self, line: usize, col: usize) -> bool {
        self.core.is_underlined(line, col)
    }

    // The same text as the cells give, read without building them.
    fn line_string(&self, line: usize) -> Option<String> {
        self.core.line_string(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::line_text;
    use crate::palette::terminal_scheme;
    use crate::style::{CellColor, UnderlineStyle};

    fn emulator(cols: u16, rows: u16) -> Emulator {
        Emulator::new(
            EmulatorConfig {
                cols,
                rows,
                scrollback: 100,
            },
            &terminal_scheme(None, &[]).theme,
        )
    }

    fn screen(term: &Emulator) -> Vec<String> {
        (term.scrollback_len()..term.length())
            .map(|line| line_text(term, line).unwrap())
            .collect()
    }

    #[test]
    fn the_content_generation_moves_with_every_change_to_the_cells() {
        let mut term = emulator(10, 3);
        let mut last = term.content_generation();
        let mut changed = |term: &Emulator, what: &str| {
            let now = term.content_generation();
            assert!(now > last, "{what} kept the generation at {now}");
            last = now;
        };
        term.write(b"a");
        changed(&term, "a write");
        term.write(b"\r\n\r\n\r\nscrolled");
        changed(&term, "a scroll");
        term.write(b"\x1b[2J");
        changed(&term, "ED 2");
        term.write(b"\x1b[?1049h");
        changed(&term, "the alternate screen");
        term.write(b"\x1b[?1049l");
        changed(&term, "leaving it");
        term.resize(12, 4);
        changed(&term, "a resize");
        term.clear();
        changed(&term, "clear");
        term.write(b"\x1b[31m");
        assert_eq!(term.content_generation(), last, "a pen change alone");
    }

    #[test]
    fn a_shorter_screen_keeps_the_cursor_line_and_scrolls_the_top_away() {
        let mut term = emulator(20, 10);
        for n in 0..8 {
            term.write(format!("line {n}\r\n").as_bytes());
        }
        term.write(b"$ ");
        term.resize(20, 4);
        assert_eq!(screen(&term), ["line 5", "line 6", "line 7", "$ "]);
        assert_eq!(term.cursor().col, 2);
        assert_eq!(
            line_text(&term, term.scrollback_len() - 1).unwrap(),
            "line 4"
        );
        // Typing goes on where the prompt is.
        term.write(b"ls");
        assert_eq!(screen(&term)[3], "$ ls");

        // Blank rows below the cursor simply go.
        let mut short = emulator(20, 10);
        short.write(b"one\r\ntwo");
        short.resize(20, 4);
        assert_eq!(screen(&short), ["one", "two", "", ""]);
        assert_eq!(short.scrollback_len(), 0);

        // A narrower and shorter screen keeps the cursor line as well.
        let mut both = emulator(20, 10);
        for n in 0..8 {
            both.write(format!("row {n}\r\n").as_bytes());
        }
        both.write(b"$ ");
        both.resize(15, 3);
        let rows = screen(&both);
        assert_eq!(rows[..2], ["row 6", "row 7"]);
        assert_eq!(rows[2].trim_end(), "$");
    }

    #[test]
    fn writes_text_and_tells_written_spaces_from_blank_cells() {
        let mut term = emulator(10, 3);
        term.write(b"abc \r\nx");
        assert_eq!(screen(&term), ["abc ", "x", ""]);
        term.write(b"\x1b[2K");
        assert_eq!(screen(&term)[1], "");
    }

    #[test]
    fn keeps_explicit_white_and_black_apart_from_the_defaults() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[37;40mA\x1b[0mB\x1b[31;47mC");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        assert_eq!(
            (cells[0].style.fg, cells[0].style.bg),
            (CellColor::Palette(7), CellColor::Palette(0))
        );
        assert_eq!(
            (cells[1].style.fg, cells[1].style.bg),
            (CellColor::Default, CellColor::Default)
        );
        assert_eq!(
            (cells[2].style.fg, cells[2].style.bg),
            (CellColor::Palette(1), CellColor::Palette(7))
        );
        assert_eq!(cells[3].style.fg, CellColor::Default);
        assert!(cells[3].text.is_empty());
        // The 256-color spellings are the same two colors, and no color stands in for them.
        term.write(b"\r\n\x1b[38;5;7;48:5:0mA\x1b[38;2;1;2;7;48;2;1;2;0mB");
        let cells = term.styled_line(term.scrollback_len() + 1).unwrap();
        assert_eq!(
            (cells[0].style.fg, cells[0].style.bg),
            (CellColor::Palette(7), CellColor::Palette(0))
        );
        assert_eq!(
            (cells[1].style.fg, cells[1].style.bg),
            (CellColor::Rgb(1, 2, 7), CellColor::Rgb(1, 2, 0))
        );
    }

    #[test]
    fn reads_the_semicolon_form_of_the_underline_color() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[4;58;5;7mA\x1b[0;4;58;2;255;0;0mB\x1b[0;4;58:5:1mC");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        let style = cells[0].style;
        assert_eq!(
            (style.underline, style.underline_color),
            (UnderlineStyle::Single, Some(CellColor::Palette(7)))
        );
        assert!(!style.blink && !style.inverse, "{style:?}");
        let style = cells[1].style;
        assert_eq!(
            (style.underline, style.underline_color),
            (UnderlineStyle::Single, Some(CellColor::Rgb(255, 0, 0)))
        );
        assert!(!style.dim, "{style:?}");
        assert_eq!(cells[2].style.underline_color, Some(CellColor::Palette(1)));
    }

    #[test]
    fn reads_colon_truecolor_with_and_without_the_color_space() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[38:2::10:20:30;48:2::40:50:60;4;58:2::70:80:90mA");
        term.write(b"\x1b[0;38:2:11:21:31;4;58:2:71:81:91mB");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        let style = cells[0].style;
        assert_eq!(
            (style.fg, style.bg, style.underline_color),
            (
                CellColor::Rgb(10, 20, 30),
                CellColor::Rgb(40, 50, 60),
                Some(CellColor::Rgb(70, 80, 90))
            )
        );
        let style = cells[1].style;
        assert_eq!(
            (style.fg, style.underline_color),
            (CellColor::Rgb(11, 21, 31), Some(CellColor::Rgb(71, 81, 91)))
        );
    }

    #[test]
    fn keeps_semicolons_in_hyperlink_urls() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b]8;id=x;https://h/p;a=1;b=2\x1b\\link\x1b]8;;\x1b\\");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        let id = cells[0].hyperlink.expect("a hyperlink");
        assert_eq!(
            term.hyperlink_url(id).as_deref(),
            Some("https://h/p;a=1;b=2")
        );
        assert_eq!(cells[4].hyperlink, None);
    }

    #[test]
    fn escape_sequences_with_intermediates_are_not_their_plain_forms() {
        let mut term = emulator(10, 4);
        // DECSC at 3;5, then DECALN homes the cursor instead of restoring it.
        term.write(b"\x1b[3;5H\x1b7\x1b[2;2H\x1b#8");
        assert_eq!((term.cursor().line, term.cursor().col), (0, 0));
        assert_eq!(screen(&term), ["EEEEEEEEEE"; 4]);
        // A character set designation ending in `=` is not DECPAM.
        term.write(b"\x1b(=");
        assert!(!term.core.application_keypad());
        term.write(b"\x1b=");
        assert!(term.core.application_keypad());
        term.write(b"\x1b(>");
        assert!(term.core.application_keypad());
    }

    #[test]
    fn soft_wraps_long_lines() {
        let mut term = emulator(4, 3);
        term.write(b"abcdef");
        let first = term.scrollback_len();
        assert!(!term.is_wrapped(first));
        assert!(term.is_wrapped(first + 1));
        assert_eq!(screen(&term)[..2], ["abcd", "ef"]);
    }

    #[test]
    fn scrolls_the_screen_into_the_scrollback_on_erase_display() {
        let mut term = emulator(10, 3);
        term.write(b"one\r\ntwo\r\n\x1b[2J\x1b[Hthree");
        assert_eq!(term.scrollback_len(), 2);
        assert_eq!(line_text(&term, 0).as_deref(), Some("one"));
        assert_eq!(line_text(&term, 1).as_deref(), Some("two"));
        assert_eq!(screen(&term)[0], "three");
    }

    #[test]
    fn answers_osc52_queries_with_an_empty_clipboard_and_writes_when_allowed() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b]52;c;?\x07\x1b]52;c;aGk=\x07");
        assert_eq!(
            term.take_events(),
            [
                EmulatorEvent::Reply(b"\x1b]52;c;\x07".to_vec()),
                EmulatorEvent::ClipboardWrite("hi".into())
            ]
        );
        term.set_allow_osc52_write(false);
        term.write(b"\x1b]52;c;aGk=\x07");
        assert!(term.take_events().is_empty());
    }

    #[test]
    fn tracks_the_working_directory_and_failed_commands() {
        let mut term = emulator(20, 4);
        term.write(b"\x1b]7;file://host/srv/app\x07");
        assert_eq!(
            term.take_events(),
            [EmulatorEvent::CwdChanged("/srv/app".into())]
        );
        term.write(b"\x1b]133;C\x07false\r\n\x1b]133;D;1\x07\x1b]133;A\x07$ ");
        assert_eq!(term.failed_command_lines(), [term.scrollback_len()]);
    }

    #[test]
    fn reports_titles_bells_and_sizes() {
        let mut term = emulator(80, 24);
        term.set_cell_size(8.4, 18.5);
        term.write(b"\x1b]0;hello\x07\x07\x1b[14t\x1b[16t\x1b[18t\x1b[21t");
        let events = term.take_events();
        assert!(events.contains(&EmulatorEvent::TitleChanged("hello".into())));
        assert!(events.contains(&EmulatorEvent::Bell));
        let replies: Vec<u8> = events
            .iter()
            .filter_map(|e| match e {
                EmulatorEvent::Reply(r) => Some(r.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(
            String::from_utf8(replies).unwrap(),
            "\x1b[4;444;672t\x1b[6;19;8t\x1b[8;24;80t"
        );
    }

    #[test]
    fn answers_and_applies_dynamic_color_requests() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b]11;?\x07");
        assert_eq!(
            term.take_events(),
            [EmulatorEvent::Reply(
                b"\x1b]11;rgb:1818/1818/1818\x1b\\".to_vec()
            )]
        );
        term.write(b"\x1b]10;rgb:ff/00/00\x07");
        assert_eq!(term.colors().foreground, Rgba::rgb(255, 0, 0));
        term.write(b"\x1bc");
        assert_eq!(term.colors().foreground, Rgba::rgb(0xcc, 0xcc, 0xcc));
    }

    #[test]
    fn resets_dynamic_colors_to_the_theme() {
        let mut term = emulator(10, 2);
        let theme = term.colors();
        term.write(b"\x1b]10;#ff0000\x07\x1b]11;#00ff00\x07\x1b]12;#0000ff\x07");
        term.write(b"\x1b]110\x07");
        let colors = term.colors();
        assert_eq!(colors.foreground, theme.foreground);
        assert_eq!(colors.background, Rgba::rgb(0, 255, 0));
        term.write(b"\x1b]111\x1b\\\x1b]112;\x07");
        assert_eq!(term.colors(), theme);
        // The pen keeps the default colors, not fixed ones from the engine.
        term.write(b"\x1b[0mx\x1b[31;42;39;49my");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        for cell in &cells[..2] {
            assert_eq!(
                (cell.style.fg, cell.style.bg),
                (CellColor::Default, CellColor::Default)
            );
        }
    }

    #[test]
    fn answers_and_applies_palette_requests() {
        let mut term = emulator(10, 2);
        let theme = term.colors();
        // The query is answered with the theme's color.
        term.write(b"\x1b]4;1;?\x07");
        let red = theme.palette.ansi[1];
        let channel = |c: u8| format!("{c:02x}{c:02x}");
        assert_eq!(
            replies(&mut term),
            format!(
                "\x1b]4;1;rgb:{}/{}/{}\x1b\\",
                channel(red.r),
                channel(red.g),
                channel(red.b)
            )
        );
        // Several pairs, sets and queries mixed, in one sequence; a bad pair is skipped.
        term.write(b"\x1b]4;1;rgb:ff/00/80;300;#fff;196;#102030;1;?\x1b\\");
        assert_eq!(replies(&mut term), "\x1b]4;1;rgb:ffff/0000/8080\x1b\\");
        let colors = term.colors();
        assert_eq!(colors.palette.ansi[1], Rgba::rgb(255, 0, 128));
        assert_eq!(colors.palette.ansi[196], Rgba::rgb(0x10, 0x20, 0x30));
        // A cell in palette color 1 is painted with the new color.
        term.write(b"\x1b[31mx");
        let cell = &term.styled_line(term.scrollback_len()).unwrap()[0];
        let painted =
            crate::style::resolve_cell(cell, &colors, &crate::style::CellContext::default());
        assert_eq!(painted.fg, Rgba::rgb(255, 0, 128));
        // OSC 104 restores listed entries, or all of them.
        term.write(b"\x1b]104;1\x07");
        assert_eq!(term.colors().palette.ansi[1], red);
        assert_eq!(term.colors().palette.ansi[196], Rgba::rgb(0x10, 0x20, 0x30));
        term.write(b"\x1b]104\x07");
        assert_eq!(term.colors(), theme);
        // A full reset drops them too.
        term.write(b"\x1b]4;2;#123456\x07\x1bc");
        assert_eq!(term.colors(), theme);
    }

    #[test]
    fn keeps_and_reports_the_special_colors() {
        let mut term = emulator(10, 2);
        let theme = term.colors();
        let fg = theme.foreground;
        let channel = |c: u8| format!("{c:02x}{c:02x}");
        let report = |ident: &str, c: Rgba| {
            format!(
                "\x1b]{ident};rgb:{}/{}/{}\x1b\\",
                channel(c.r),
                channel(c.g),
                channel(c.b)
            )
        };
        // Unset, they read as the theme's foreground, in either numbering.
        term.write(b"\x1b]4;256;?\x07\x1b]5;4;?\x07");
        assert_eq!(replies(&mut term), report("4;256", fg) + &report("5;4", fg));
        // OSC 4 256–260 and OSC 5 0–4 are the same five colors; 261 and OSC 5 5 are not colors.
        term.write(b"\x1b]4;256;#010203;261;#ffffff\x07\x1b]5;3;#040506;5;#ffffff\x07");
        term.write(b"\x1b]5;0;?\x07\x1b]4;259;?\x07");
        assert_eq!(
            replies(&mut term),
            report("5;0", Rgba::rgb(1, 2, 3)) + &report("4;259", Rgba::rgb(4, 5, 6))
        );
        // They change no palette entry and nothing painted.
        assert_eq!(term.colors(), theme);
        // OSC 105 resets the listed ones or all; OSC 104 with an index too.
        term.write(b"\x1b]105;0\x07\x1b]5;0;?;3;?\x07");
        assert_eq!(
            replies(&mut term),
            report("5;0", fg) + &report("5;3", Rgba::rgb(4, 5, 6))
        );
        term.write(b"\x1b]104;259\x07\x1b]5;3;?\x07");
        assert_eq!(replies(&mut term), report("5;3", fg));
        term.write(b"\x1b]5;1;#070809\x07\x1b]4;1;#0a0b0c\x07\x1b]105\x07\x1b]5;1;?\x07");
        assert_eq!(replies(&mut term), report("5;1", fg));
        assert_eq!(term.colors().palette.ansi[1], Rgba::rgb(10, 11, 12));
        // A bare OSC 104 resets them along with the palette, as in xterm.
        term.write(b"\x1b]5;2;#070809\x07\x1b]104\x07\x1b]5;2;?\x07");
        assert_eq!(replies(&mut term), report("5;2", fg));
        // The color stack saves them with the others.
        term.write(b"\x1b]5;4;#0d0e0f\x07\x1b[#P\x1b]105\x07\x1b[#Q\x1b]5;4;?\x07");
        assert_eq!(replies(&mut term), report("5;4", Rgba::rgb(13, 14, 15)));
    }

    #[test]
    fn the_color_stack_saves_and_restores_palette_and_dynamic_colors() {
        let mut term = emulator(10, 2);
        let theme = term.colors();
        let set = b"\x1b]4;1;#ff0000\x07\x1b]10;#00ff00\x07\x1b]11;#0000ff\x07\x1b]12;#ffff00\x07";
        term.write(set);
        let first = term.colors();
        // CSI # P saves them; changes after it, and an OSC 104/110 reset, are undone by CSI # Q.
        term.write(b"\x1b[#P\x1b]4;1;#123456;2;#654321\x07\x1b]10;#111111\x07\x1b]111\x07");
        assert_ne!(term.colors(), first);
        term.write(b"\x1b[#Q");
        assert_eq!(term.colors(), first);
        assert_eq!(term.colors().palette.ansi[2], theme.palette.ansi[2]);
        // The theme's own colors were saved as such: popping an entry pushed before any
        // change brings the theme back.
        term.write(b"\x1b]104\x07\x1b]110\x07\x1b]111\x07\x1b]112\x07\x1b[#P");
        term.write(set);
        term.write(b"\x1b[#Q");
        assert_eq!(term.colors(), theme);
        // The report counts entries and the most unnumbered pushes reached.
        term.write(b"\x1b[#P\x1b[#P\x1b[#R");
        assert_eq!(replies(&mut term), "\x1b[?2;2#Q");
        // Numbered slots: store into slot 5, restore it later.
        term.write(set);
        term.write(b"\x1b[5#P\x1b]104\x07\x1b]110;\x07\x1b]111\x07\x1b]112\x07");
        assert_eq!(term.colors(), theme);
        term.write(b"\x1b[5#Q\x1b[#R");
        assert_eq!(term.colors(), first);
        assert_eq!(replies(&mut term), "\x1b[?4;2#Q");
        // RIS empties the stack.
        term.write(b"\x1bc\x1b[#Q\x1b[#R");
        assert_eq!(term.colors(), theme);
        assert_eq!(replies(&mut term), "\x1b[?0;0#Q");
    }

    #[test]
    fn sgr_21_is_a_double_underline() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[21mA\x1b[24mB");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        assert_eq!(cells[0].style.underline, UnderlineStyle::Double);
        assert_eq!(cells[1].style.underline, UnderlineStyle::None);
    }

    #[test]
    fn tracks_mouse_modes_and_cursor_styles() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[?1002h\x1b[?1006h\x1b[6 q");
        assert_eq!(
            (term.mouse_protocol(), term.mouse_encoding()),
            (MouseProtocol::Drag, MouseEncoding::Sgr)
        );
        assert_eq!(
            (term.cursor().shape, term.cursor().blink),
            (Some(CursorShape::Bar), Some(false))
        );
        term.write(b"\x1b[?1002l");
        assert_eq!(term.mouse_protocol(), MouseProtocol::None);
    }

    #[test]
    fn keeps_a_scrolled_back_viewport_on_its_lines() {
        let mut term = emulator(10, 2);
        for index in 0..10 {
            term.write(format!("line {index}\r\n").as_bytes());
        }
        term.scroll_lines(-3);
        let top = term.viewport_top();
        let text = line_text(&term, top);
        term.write(b"more\r\nmore\r\n");
        assert_eq!(line_text(&term, term.viewport_top()), text);
        term.scroll_to_bottom();
        assert_eq!(term.display_offset(), 0);
    }

    #[test]
    fn clears_everything_but_the_prompt_line() {
        let mut term = emulator(10, 3);
        term.write(b"a\r\nb\r\nc\r\nd\r\n$ ls");
        term.clear();
        assert_eq!(term.scrollback_len(), 0);
        assert_eq!(screen(&term), ["$ ls", "", ""]);
        assert_eq!((term.cursor().line, term.cursor().col), (0, 4));
    }

    #[test]
    fn places_kitty_images_and_keeps_them_with_their_lines() {
        use base64::Engine;
        let mut term = emulator(20, 4);
        term.set_cell_size(8.0, 16.0);
        let pixels = base64::engine::general_purpose::STANDARD.encode([255u8; 2 * 2 * 4]);
        term.write(format!("x\r\n\x1b_Ga=T,f=32,s=2,v=2;{pixels}\x1b\\").as_bytes());
        let pictures = term.pictures();
        assert_eq!(pictures.len(), 1);
        let picture = &pictures[0];
        assert_eq!(
            (picture.line, picture.width, picture.height),
            (1, 2, 2),
            "on the line its last row was written on"
        );
        assert_eq!((picture.columns, picture.rows), (1, 1));
        let tile = PictureTile {
            col: 0,
            picture: Some(picture.id),
            tile: 0,
        };
        assert_eq!(term.picture_lines(), [(1, vec![tile])]);
        term.write(b"\r\n\r\n\r\n\r\n\r\n");
        let pictures = term.pictures();
        assert_eq!(
            pictures.len(),
            1,
            "the picture scrolls into the scrollback with its line"
        );
        assert_eq!(pictures[0].line, 1);
        assert_eq!(term.picture_tiles(1), [tile]);
        // The cell is the picture's and has no text.
        assert_eq!(line_text(&term, 1).unwrap(), "");
    }

    /// Where a terminal shows pictures: the first buffer line and the first column of the
    /// cells that do, and how many columns and rows they are.
    fn shown_pictures(term: &Emulator) -> Option<(usize, usize, usize, usize)> {
        let lines: Vec<(usize, Vec<usize>)> = term
            .picture_lines()
            .into_iter()
            .map(|(line, tiles)| {
                let shown = tiles.iter().filter(|tile| tile.picture.is_some());
                (line, shown.map(|tile| tile.col).collect::<Vec<_>>())
            })
            .filter(|(_, cols)| !cols.is_empty())
            .collect();
        let (first, cols) = lines.first()?;
        Some((*first, cols[0], cols.len(), lines.len()))
    }

    /// The frames of `hack/terminal-graphics.test.mjs`: a full-screen program crops a picture
    /// by sending it again, moves it by placing the picture it sent before, and drops it.
    #[test]
    fn a_picture_a_full_screen_program_crops_and_moves_stays_whole() {
        let graphics = |command: &str, data: &str| format!("\x1b_G{command},q=2;{data}\x1b\\");
        let place = |rows: usize, send: bool| {
            if send {
                graphics(&format!("a=T,i=1,C=1,c=60,r={rows},f=24,s=1,v=1"), "/wAA")
            } else {
                graphics(&format!("a=p,i=1,C=1,c=60,r={rows}"), "")
            }
        };
        let remove = |selector: &str| graphics(&format!("a=d,d={selector},i=1"), "");
        let mut term = emulator(100, 25);
        term.set_cell_size(8.0, 16.0);
        let mut frame = |name: &str, top: usize, rows: usize, data: String| {
            term.write(format!("\x1b[?2026h\x1b[{};3H{data}\x1b[?2026l", top + 1).as_bytes());
            let expected = (rows > 0).then_some((top, 2, 60, rows));
            assert_eq!(shown_pictures(&term), expected, "{name}");
        };
        // The program sends a new bitmap at a viewport edge, but only moves its placement
        // while the entire image stays in the viewport.
        frame(
            "initial",
            0,
            17,
            format!("\x1b[?1049h\x1b[1;3H{}", place(17, true)),
        );
        frame("crop", 0, 14, remove("I") + &place(14, true));
        frame("move down", 4, 14, remove("i") + &place(14, false));
        frame("move up", 1, 14, remove("a") + &place(14, false));
        frame("release", 0, 0, remove("I") + &place(14, false));
    }

    fn kitty_image(id: u32, side: usize) -> String {
        use base64::Engine;
        let pixels = base64::engine::general_purpose::STANDARD.encode(vec![255u8; side * side * 4]);
        format!("\x1b_Ga=T,i={id},f=32,s={side},v={side},C=1;{pixels}\x1b\\")
    }

    #[test]
    fn keeps_images_within_the_storage_limit_dropping_the_oldest() {
        let mut term = emulator(20, 4);
        term.set_cell_size(8.0, 16.0);
        assert_eq!(term.image_storage_limit(), ACTIVE_IMAGE_STORAGE_MB);
        // Three images of 250×250 pixels: 0.25 MB each.
        for id in 1..=3 {
            term.write(kitty_image(id, 250).as_bytes());
        }
        let ids = |term: &Emulator| -> Vec<u64> {
            let pictures = term.pictures();
            pictures.iter().map(|picture| picture.id).collect()
        };
        assert_eq!(ids(&term), [1, 2, 3]);
        assert!((term.image_storage_usage() - 0.75).abs() < 1e-9);
        // The smallest limit the addon takes holds two of them: the oldest goes.
        term.set_image_storage_limit(0.5);
        assert_eq!(ids(&term), [2, 3]);
        // A new image makes room by dropping the oldest again.
        term.write(kitty_image(4, 250).as_bytes());
        assert_eq!(ids(&term), [3, 4]);
        // An image larger than the whole limit is still shown, alone.
        term.write(kitty_image(5, 400).as_bytes());
        assert_eq!(ids(&term), [5]);
        assert_eq!(term.pictures()[0].width, 400);
        // The cells of the pictures that went still name them, and show a placeholder.
        assert!(term.picture(4).is_none());
        assert!(term.has_pictures());
        // A background tab's limit is a quarter of the visible one's.
        assert_eq!(BACKGROUND_IMAGE_STORAGE_MB * 4.0, ACTIVE_IMAGE_STORAGE_MB);
    }

    #[test]
    fn rewraps_the_scrollback_with_the_width_and_keeps_marks_on_their_lines() {
        let mut term = emulator(10, 3);
        term.write(b"0123456789abcdef\r\n");
        term.write(b"\x1b]133;C\x07false\r\n\x1b]133;D;1\x07");
        for i in 0..5 {
            term.write(format!("line {i}\r\n").as_bytes());
        }
        let failed = term.failed_command_lines();
        assert_eq!(failed.len(), 1);
        assert!(failed[0] < term.scrollback_len());
        assert_eq!(line_text(&term, failed[0]).unwrap(), "false");
        // Wider: the line the old width wrapped joins; the lines below move up with their marks.
        term.resize(20, 3);
        assert_eq!(line_text(&term, 0).unwrap(), "0123456789abcdef");
        let failed = term.failed_command_lines();
        assert_eq!(line_text(&term, failed[0]).unwrap(), "false");
        // Narrower: stored lines wrap instead of being clipped.
        term.resize(4, 3);
        assert_eq!(line_text(&term, 0).unwrap(), "0123");
        assert!(term.is_wrapped(1));
        assert_eq!(term.buffer_text().lines().next(), Some("0123456789abcdef"));
        let failed = term.failed_command_lines();
        assert_eq!(line_text(&term, failed[0]).unwrap(), "fals");
        assert_eq!(line_text(&term, failed[0] + 1).unwrap(), "e");
    }

    #[test]
    fn a_scrolled_back_viewport_keeps_its_index_through_a_rewrap_as_xterm_does() {
        let mut term = emulator(10, 3);
        for i in 0..20 {
            term.write(format!("{i:02}-abcdefghij\r\n").as_bytes());
        }
        // Each line takes two rows; scroll back to the one starting "05-".
        let target = (0..term.length())
            .find(|line| line_text(&term, *line).unwrap().starts_with("05-"))
            .unwrap();
        assert_eq!(target, 10);
        term.scroll_to_line(target);
        // xterm's ydisp stays where it is while the rows above it join.
        term.resize(20, 3);
        assert_eq!(term.viewport_top(), 10);
        assert!(line_text(&term, 10).unwrap().starts_with("10-"));
        assert_eq!(term.display_offset(), 8);
        // At the bottom the viewport stays at the bottom.
        term.scroll_to_bottom();
        term.resize(5, 3);
        assert_eq!(term.display_offset(), 0);
    }

    #[test]
    fn the_screen_and_the_scrollback_reflow_as_one_buffer() {
        let mut term = emulator(10, 3);
        term.write(b"$ echo 0123456789abcdefghij\r\nout\r\n$ ");
        // The command line takes three rows, the first two in the scrollback.
        assert_eq!(term.scrollback_len(), 2);
        assert_eq!(screen(&term), ["defghij", "out", "$ "]);
        term.resize(30, 3);
        // The line comes back from the scrollback whole, and the cursor keeps its line.
        assert_eq!(term.scrollback_len(), 0);
        assert_eq!(screen(&term), ["$ echo 0123456789abcdefghij", "out", "$ "]);
        assert_eq!((term.cursor().line, term.cursor().col), (2, 2));
        term.write(b"ls");
        assert_eq!(screen(&term)[2], "$ ls");
        // Narrower again: the line wraps back into the scrollback, the cursor stays on its own.
        term.resize(10, 3);
        assert_eq!(screen(&term), ["defghij", "out", "$ ls"]);
        assert_eq!(line_text(&term, 0).unwrap(), "$ echo 012");
        assert!(term.is_wrapped(1));
    }

    #[test]
    fn a_resize_leaves_the_line_the_cursor_is_on_to_the_program() {
        // xterm.js does not reflow the logical line the cursor is on (`reflowCursorLine` is
        // off): the shell redraws its prompt after the resize. Its rows are cut or padded and
        // the cursor keeps its row. Engine 0.100.0 and later reflow that line too.
        let prompt = b"line 0\r\nline 1\r\n$ abcdefghijklmnopqrstuvwxyz0123";

        // Wider, with the cursor at the end of the wrapped command line.
        let mut term = emulator(20, 6);
        term.write(prompt);
        term.resize(40, 6);
        assert_eq!(
            screen(&term)[2..4],
            ["$ abcdefghijklmnopqr", "stuvwxyz0123"]
        );
        assert!(term.is_wrapped(3));
        assert_eq!((term.cursor().line, term.cursor().col), (3, 12));

        // Narrower: the rows are cut at the new width.
        let mut term = emulator(20, 6);
        term.write(prompt);
        term.resize(12, 6);
        assert_eq!(screen(&term)[2..4], ["$ abcdefghij", "stuvwxyz0123"]);
        assert_eq!((term.cursor().line, term.cursor().col), (3, 11));

        // The cursor on the first row of its line stays on that row.
        let mut term = emulator(20, 6);
        term.write(prompt);
        term.write(b"\x1b[3;5H");
        term.resize(40, 6);
        assert_eq!((term.cursor().line, term.cursor().col), (2, 4));
        term.write(b"#");
        assert_eq!(screen(&term)[1..3], ["line 1", "$ ab#defghijklmnopqr"]);

        // A prompt on one row, narrower than its text and back: cut, the cursor on its row.
        let mut term = emulator(20, 6);
        term.write(b"line 0\r\nline 1\r\n$ abcdefghijkl");
        term.resize(12, 6);
        assert_eq!(screen(&term)[2..4], ["$ abcdefghij", ""]);
        term.resize(20, 6);
        assert_eq!(screen(&term)[2..4], ["$ abcdefghij", ""]);
        assert_eq!(term.cursor().line, 2);
    }

    #[test]
    fn a_taller_screen_brings_lines_back_from_the_scrollback() {
        let mut term = emulator(10, 3);
        term.write(b"one\r\ntwo\r\nthree\r\nfour\r\n$ ");
        assert_eq!(term.scrollback_len(), 2);
        term.resize(10, 5);
        assert_eq!(term.scrollback_len(), 0);
        assert_eq!(screen(&term), ["one", "two", "three", "four", "$ "]);
        assert_eq!((term.cursor().line, term.cursor().col), (4, 2));
    }

    #[test]
    fn marks_follow_their_lines_through_a_resize_behind_a_full_screen_program() {
        let mut term = emulator(10, 4);
        term.write(b"0123456789abcdef\r\n");
        term.write(b"\x1b]133;C\x07false\r\n\x1b]133;D;1\x07$ ");
        let failed = term.failed_command_lines();
        assert_eq!(line_text(&term, failed[0]).unwrap(), "false");
        term.write(b"\x1b[?1049hfull screen");
        // Wider: the wrapped line above joins behind the program, and the mark moves up.
        term.resize(20, 4);
        term.write(b"\x1b[?1049l");
        assert_eq!(line_text(&term, 0).unwrap(), "0123456789abcdef");
        let failed = term.failed_command_lines();
        assert_eq!(failed, [1]);
        assert_eq!(line_text(&term, failed[0]).unwrap(), "false");
        // Narrower, and seen while the program still runs: the scrollbar's marks are the
        // primary screen's.
        term.write(b"\x1b[?1049h");
        term.resize(4, 4);
        term.write(b"\x1b[?1049l");
        let failed = term.failed_command_lines();
        assert_eq!(line_text(&term, failed[0]).unwrap(), "fals");
        assert_eq!(line_text(&term, failed[0] + 1).unwrap(), "e");
    }

    #[test]
    fn a_mark_on_a_row_that_joins_the_line_above_is_disposed() {
        let mut term = emulator(4, 4);
        // A failed command whose mark sits on the second row of a wrapped line.
        term.write(b"abcde\x1b]133;C\x07fgh\r\n\x1b]133;D;1\x07$ ");
        assert_eq!(term.failed_command_lines(), [1]);
        term.resize(8, 4);
        assert_eq!(line_text(&term, 0).unwrap(), "abcdefgh");
        assert!(term.failed_command_lines().is_empty());
    }

    #[test]
    fn changes_the_scrollback_size_of_a_running_terminal() {
        let mut term = emulator(10, 3);
        for i in 0..50 {
            term.write(format!("{i}\r\n").as_bytes());
        }
        assert_eq!(term.scrollback_len(), 48);
        let trimmed = term.lines_trimmed();
        term.scroll_to_top();
        term.set_scrollback_limit(10);
        assert_eq!(term.scrollback_limit(), 10);
        assert_eq!(term.scrollback_len(), 10);
        // The dropped lines count as trimmed; the viewport stays inside the buffer.
        assert_eq!(term.lines_trimmed(), trimmed + 38);
        assert_eq!(term.display_offset(), 10);
        assert_eq!(line_text(&term, 0).unwrap(), "38");
        // More scrollback keeps what is there and lets more in.
        term.set_scrollback_limit(100);
        for i in 50..70 {
            term.write(format!("{i}\r\n").as_bytes());
        }
        assert_eq!(term.scrollback_len(), 30);
        assert_eq!(line_text(&term, 0).unwrap(), "38");
    }

    #[test]
    fn places_sixel_and_iterm2_images() {
        use base64::Engine;
        let mut term = emulator(20, 6);
        term.set_cell_size(8.0, 16.0);
        // A 1×6 red sixel column.
        term.write(b"\x1bPq#0;2;100;0;0#0~\x1b\\");
        assert_eq!(term.pictures().len(), 1, "sixel");
        assert_eq!(term.pictures()[0].protocol, PictureProtocol::Sixel);
        // A 1×1 PNG through iTerm2's OSC 1337.
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";
        let size = base64::engine::general_purpose::STANDARD
            .decode(PNG)
            .unwrap()
            .len();
        term.write(format!("\r\n\x1b]1337;File=inline=1;size={size}:{PNG}\x07").as_bytes());
        assert_eq!(term.pictures().len(), 2, "iTerm2");
        assert_eq!(term.pictures()[1].protocol, PictureProtocol::Iterm);
    }

    #[test]
    fn exports_text_and_recent_lines() {
        let mut term = emulator(10, 3);
        term.write(b"one\r\n\r\ntwo\r\n$ ");
        assert_eq!(term.buffer_text(), "one\n\ntwo\n$ \n");
        assert_eq!(term.recent_lines(2), ["two", "$ "]);
    }

    #[test]
    fn an_implicit_cr_returns_each_received_line_feed_to_the_start_of_the_line() {
        let mut term = emulator(10, 3);
        term.write(b"ab\ncd");
        assert_eq!(screen(&term)[1], "  cd");
        let mut term = emulator(10, 3);
        term.set_implicit_cr(true);
        term.write(b"ab\ncd");
        assert_eq!(screen(&term)[1], "cd");
        // It outlives a reset, and switches off again.
        term.write(b"\x1bcx\ny");
        assert_eq!(screen(&term)[1], "y");
        term.set_implicit_cr(false);
        term.write(b"\nz");
        assert_eq!(screen(&term)[2], " z");
    }

    fn program_status(term: &mut Emulator) -> Vec<ProgramStatusSignal> {
        term.take_events()
            .into_iter()
            .filter_map(|event| match event {
                EmulatorEvent::ProgramStatus(signal) => Some(signal),
                _ => None,
            })
            .collect()
    }

    fn replies(term: &mut Emulator) -> String {
        let bytes: Vec<u8> = term
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                EmulatorEvent::Reply(reply) => Some(reply),
                _ => None,
            })
            .flatten()
            .collect();
        String::from_utf8(bytes).unwrap()
    }

    /// What a program can ask of a terminal, by the list of `muteTerminalReplies`.
    const QUESTIONS: [&str; 16] = [
        // Device attributes: primary, secondary, tertiary.
        "\x1b[c",
        "\x1b[>c",
        "\x1b[=c",
        // Status and cursor position reports.
        "\x1b[5n",
        "\x1b[6n",
        "\x1b[?6n",
        // Mode requests.
        "\x1b[4$p",
        "\x1b[?2026$p",
        // The terminal's name and version, the keyboard protocol's flags.
        "\x1b[>q",
        "\x1b[?u",
        // Window reports.
        "\x1b[18t",
        "\x1b[14t",
        // Settings and terminfo capabilities.
        "\x1bP$qm\x1b\\",
        // Colors, the clipboard and the program states the terminal shows.
        "\x1b]11;?\x1b\\",
        "\x1b]52;c;?\x1b\\",
        "\x1b]7501;?\x1b\\",
    ];

    // Port of tests/unit/client/rex-replies.test.ts onto the emulator: the engine answers by
    // itself, so the answers are held back in place of the questions.
    #[test]
    fn a_muted_terminal_takes_every_question_it_would_answer() {
        let mut asked = emulator(20, 3);
        let mut answered = 0;
        for question in QUESTIONS {
            asked.write(question.as_bytes());
            answered += usize::from(!replies(&mut asked).is_empty());
        }
        // Without it, most of them are answered (the engine knows no `DECRQSS`).
        assert!(answered >= 12, "{answered}");

        let mut muted = emulator(20, 3);
        muted.set_replies_muted(true);
        for question in QUESTIONS {
            muted.write(question.as_bytes());
            assert_eq!(replies(&mut muted), "", "{question:?}");
        }
        // The answer to a picture as well, which the server has given already.
        muted.write(b"\x1b_Gi=31,a=q,s=1,v=1,f=24;AAAA\x1b\\");
        assert_eq!(replies(&mut muted), "");
    }

    #[test]
    fn a_muted_terminal_lets_through_what_only_sets_something() {
        let mut term = emulator(20, 3);
        term.set_replies_muted(true);
        term.write(
            b"\x1b]0;a title?\x1b\\\x1b]52;c;aGk=\x1b\\\x1b]7501;state=working:app=make\x1b\\",
        );
        let events = term.take_events();
        assert!(events.contains(&EmulatorEvent::TitleChanged("a title?".into())));
        assert!(events.contains(&EmulatorEvent::ClipboardWrite("hi".into())));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, EmulatorEvent::ProgramStatus(_)))
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, EmulatorEvent::Reply(_)))
        );
        // Colors that are set are set, and text is drawn.
        term.write(b"\x1b]11;rgb:00/00/ff\x1b\\\x1b[1mbold");
        assert_eq!(screen(&term)[0], "bold");
    }

    #[test]
    fn a_terminal_answers_again_once_it_is_no_longer_muted() {
        let mut term = emulator(20, 3);
        term.set_replies_muted(true);
        term.write(b"\x1b[c\x1b]7501;?\x1b\\");
        assert_eq!(replies(&mut term), "");
        term.set_replies_muted(false);
        // What was asked meanwhile stays unanswered.
        term.write(b"\x1b[6n");
        assert_eq!(replies(&mut term), "\x1b[1;1R");
        term.write(b"\x1b]7501;?\x1b\\");
        assert_ne!(replies(&mut term), "");
    }

    #[test]
    fn passes_program_status_reports_on_and_answers_the_query_on_the_session() {
        use crate::program_status::{ProgramState, ProgramStatusRecord};
        let mut term = emulator(20, 3);
        term.write(b"\x1b]7501;state=working:app=make\x1b\\");
        assert_eq!(
            program_status(&mut term),
            [ProgramStatusSignal::Report(ProgramStatusReport::Report(
                ProgramStatusRecord {
                    app: Some("make".into()),
                    ..ProgramStatusRecord::new("", ProgramState::Working)
                }
            ))]
        );
        // The support query is answered in order with the engine's own replies (DA1 here).
        term.write(b"\x1b]7501;?\x07\x1b[c");
        let answer = replies(&mut term);
        assert!(answer.starts_with(PROGRAM_STATUS_QUERY_REPLY), "{answer:?}");
        assert!(
            answer.len() > PROGRAM_STATUS_QUERY_REPLY.len(),
            "DA1 answered too"
        );
        // Garbage is dropped; nothing reaches the screen.
        term.write(b"\x1b]7501;state=sleeping\x07");
        assert_eq!(program_status(&mut term), []);
        assert_eq!(screen(&term), ["", "", ""]);
    }

    #[test]
    fn ignores_program_status_and_stays_silent_when_turned_off() {
        let mut term = emulator(20, 3);
        term.set_program_status(false);
        term.write(b"\x1b]7501;?\x07\x1b]7501;state=working\x07");
        assert_eq!(term.take_events(), []);
    }

    #[test]
    fn reports_a_new_prompt_and_a_reset_without_hiding_them_from_shell_integration() {
        let mut term = emulator(20, 3);
        term.write(b"\x1b]133;C\x07");
        assert_eq!(program_status(&mut term), []);
        term.write(b"\x1b]133;A\x07$ \x1b]633;A;x\x07");
        assert_eq!(
            program_status(&mut term),
            [ProgramStatusSignal::Prompt, ProgramStatusSignal::Prompt]
        );
        assert_eq!(screen(&term)[0], "$ ");
        term.write(b"\x1bc");
        assert_eq!(program_status(&mut term), [ProgramStatusSignal::Reset]);
    }

    // ---- what the emulator does on top of the engine, each as xterm.js does it ----------

    #[test]
    fn says_it_is_the_xterm_js_of_the_electron_app() {
        let mut term = emulator(20, 4);
        term.write(b"\x1b[c\x1b[>c\x1b[>q");
        assert_eq!(
            replies(&mut term),
            "\x1b[?62;4;9;22c\x1b[>0;276;0c\x1bP>|xterm.js(6.1.0-beta.340)\x1b\\"
        );
        // Only the request without a parameter, or with 0, is answered.
        term.write(b"\x1b[1c\x1b[>1c\x1b[>1q\x1b[0c");
        assert_eq!(replies(&mut term), "\x1b[?62;4;9;22c");
        // xterm.js has no answer to XTGETTCAP.
        term.write(b"\x1bP+q544e\x1b\\");
        assert_eq!(replies(&mut term), "");
    }

    #[test]
    fn answers_status_requests_as_xterm_js_does() {
        let mut term = emulator(20, 6);
        term.write(b"\x1bP$qm\x1b\\\x1bP$qr\x1b\\\x1bP$q q\x1b\\");
        assert_eq!(
            replies(&mut term),
            "\x1bP1$r0m\x1b\\\x1bP1$r1;6r\x1b\\\x1bP1$r1 q\x1b\\"
        );
        term.write(b"\x1bP$q\"p\x1b\\\x1bP$q\"q\x1b\\\x1bP$qs\x1b\\");
        assert_eq!(
            replies(&mut term),
            "\x1bP1$r61;1\"p\x1b\\\x1bP1$r0\"q\x1b\\\x1bP0$r\x1b\\"
        );
        // What the program set, and asking for the scroll region moves nothing. The cursor is
        // the one of the options, whatever DECSCUSR chose.
        term.write(b"\x1b[2;4r\x1b[3;5Hx\x1b[5 q\x1b[1\"q");
        term.write(b"\x1bP$qr\x1b\\\x1bP$q q\x1b\\\x1bP$q\"q\x1b\\y");
        assert_eq!(
            replies(&mut term),
            "\x1bP1$r2;4r\x1b\\\x1bP1$r1 q\x1b\\\x1bP1$r1\"q\x1b\\"
        );
        term.set_cursor_options(CursorShape::Bar, false);
        term.write(b"\x1b[?12h\x1bP$q q\x1b\\\x1b[?12$p");
        assert_eq!(replies(&mut term), "\x1bP1$r6 q\x1b\\\x1b[?12;2$y");
        assert_eq!(screen(&term)[2], "    xy");
        // The region still holds: a line feed on its last row scrolls inside it.
        term.write(b"\x1b[4;1Hlast\nz");
        assert_eq!(screen(&term)[2..5], ["last", "    z", ""]);
    }

    /// `CSI ? 996 n`, and the reports `CSI ? 2031 h` asks for: one for every color a program
    /// or the theme sets (`CoreBrowserTerminal._reportColorScheme`, `ThemeService`).
    #[test]
    fn tells_dark_colors_from_light_ones() {
        let mut term = emulator(10, 2);
        term.write(b"\x1b[?996n");
        assert_eq!(replies(&mut term), "\x1b[?997;1n");
        term.write(b"\x1b]11;#ffffff\x07\x1b[?996n");
        assert_eq!(replies(&mut term), "\x1b[?997;2n");
        term.write(b"\x1b[?2031h\x1b]111\x07");
        assert_eq!(replies(&mut term), "\x1b[?997;1n");
        term.write(b"\x1b]4;1;#123456;3;#654321\x07\x1b]104;1;3\x07\x1b]104\x07");
        assert_eq!(replies(&mut term), "\x1b[?997;1n".repeat(5));
        term.write(b"\x1b]10;#000000;#ffffff\x07");
        assert_eq!(replies(&mut term), "\x1b[?997;2n".repeat(2));
        // The theme the user picks is a change too.
        term.write(b"\x1b]110\x07\x1b]111\x07");
        term.take_events();
        let mut light = term.theme().clone();
        (light.background, light.foreground) = ("#ffffff".into(), "#000000".into());
        term.set_theme(&light);
        assert_eq!(replies(&mut term), "\x1b[?997;2n");
        // Both resets end the reports.
        term.write(b"\x1b[!p\x1b]11;#000000\x07\x1b[?2031h\x1bc\x1b]11;#ffffff\x07");
        assert_eq!(replies(&mut term), "");
    }

    #[test]
    fn reports_the_cursor_and_knows_no_mode_xterm_js_lacks() {
        let mut term = emulator(20, 4);
        term.write(b"ab\x1b[?6n\x1b[?2027$p\x1b[?69$p\x1b[?2027h\x1b[?69h\x1b[?2027$p");
        assert_eq!(
            replies(&mut term),
            "\x1b[?1;3R\x1b[?2027;0$y\x1b[?69;0$y\x1b[?2027;0$y"
        );
        // Every character keeps its own width, and `CSI s` saves the cursor.
        term.write("\r\u{1F468}\u{200D}\u{1F4BB}x".as_bytes());
        assert_eq!(term.cursor().col, 5);
        term.write(b"\r\x1b[2Kab\x1b[s\r\ncd\x1b[uX");
        assert_eq!(screen(&term)[..2], ["abX", "cd"]);
    }

    /// DECRQM, mode by mode what xterm.js's `requestMode` answers.
    #[test]
    fn a_mode_is_reported_as_xterm_js_reports_it() {
        let ask = |term: &mut Emulator, private: bool, modes: &[u32]| -> Vec<(u32, u8)> {
            let mark = if private { "?" } else { "" };
            modes
                .iter()
                .map(|mode| {
                    term.write(format!("\x1b[{mark}{mode}$p").as_bytes());
                    let reply = replies(term);
                    let value = reply
                        .strip_prefix(&format!("\x1b[{mark}{mode};"))
                        .and_then(|rest| rest.strip_suffix("$y"))
                        .unwrap_or_else(|| panic!("mode {mode} was answered {reply:?}"));
                    (*mode, value.parse().unwrap())
                })
                .collect()
        };
        let private = [
            1, 3, 6, 7, 8, 9, 12, 25, 45, 47, 66, 67, 69, 1000, 1002, 1003, 1004, 1005, 1006, 1007,
            1015, 1016, 1042, 1047, 1048, 1049, 2004, 2026, 2027, 9001, 70000,
        ];
        let mut term = emulator(20, 4);
        assert_eq!(
            ask(&mut term, true, &private),
            [
                (1, 2),
                (3, 0),
                (6, 2),
                (7, 1),
                (8, 3),
                (9, 2),
                (12, 1),
                (25, 1),
                (45, 2),
                (47, 2),
                (66, 2),
                (67, 4),
                (69, 0),
                (1000, 2),
                (1002, 2),
                (1003, 2),
                (1004, 2),
                (1005, 4),
                (1006, 2),
                (1007, 0),
                (1015, 4),
                (1016, 2),
                (1042, 0),
                (1047, 2),
                (1048, 1),
                (1049, 2),
                (2004, 2),
                (2026, 2),
                (2027, 0),
                (9001, 0),
                (70000, 0),
            ]
        );
        assert_eq!(
            ask(&mut term, false, &[2, 4, 12, 20, 99]),
            [(2, 4), (4, 2), (12, 3), (20, 2), (99, 0)]
        );
        // Each as the program set it.
        term.write(b"\x1b[?1;6;66;1004;2004;2026h\x1b[?7;25l\x1b[4;20h\x1b[2 q");
        // Turning the focus reports on is answered with who has the focus.
        assert_eq!(replies(&mut term), "\x1b[O");
        term.set_focused(true);
        term.write(b"\x1b[?1004l\x1b[?1004h");
        assert_eq!(replies(&mut term), "\x1b[I");
        term.write(b"\x1b[?1003h\x1b[?1016h\x1b[?47h");
        let set: Vec<u32> = ask(&mut term, true, &private)
            .into_iter()
            .filter_map(|(mode, value)| (value == 1).then_some(mode))
            .collect();
        // Mode 12 is the option `cursorBlink`, which DECSCUSR leaves alone.
        assert_eq!(
            set,
            [
                1, 6, 12, 47, 66, 1003, 1004, 1016, 1047, 1048, 1049, 2004, 2026
            ]
        );
        let reset: Vec<u32> = ask(&mut term, true, &[7, 25, 9, 1000, 1002, 1006])
            .into_iter()
            .filter_map(|(mode, value)| (value == 2).then_some(mode))
            .collect();
        assert_eq!(reset, [7, 25, 9, 1000, 1002, 1006]);
        assert_eq!(ask(&mut term, false, &[4, 20]), [(4, 1), (20, 1)]);
    }

    #[test]
    fn the_plain_alternate_screens_take_the_cursor_along_and_save_nothing() {
        let mut term = emulator(20, 4);
        term.write(b"abc\x1b7\x1b[?47hone");
        assert!(term.is_alt_screen());
        assert_eq!(screen(&term)[0], "   one");
        term.write(b"\x1b[?47l1");
        assert!(!term.is_alt_screen());
        assert_eq!(screen(&term)[0], "abc   1");
        // What DECSC saved before is still what DECRC restores.
        term.write(b"\x1b8X");
        assert_eq!(screen(&term)[0], "abcX  1");
        // `?1047` the same; the alternate screen starts empty each time.
        term.write(b"\x1b[?1047h");
        assert_eq!(screen(&term)[0], "");
        term.write(b"two\x1b[?1047l2");
        assert_eq!(screen(&term)[0], "abcX  12");
        // `?1048` is DECSC and DECRC.
        term.write(b"\x1b[?1048h\r\nq\x1b[?1048l3");
        assert_eq!(screen(&term)[..2], ["abcX  123", "q"]);

        // In with `?47h`, out with `?1049l`: the cursor DECSC saved comes back.
        let mut term = emulator(20, 4);
        term.write(b"ab\x1b7cd\x1b[?47hxyz\x1b[?1049lX");
        assert!(!term.is_alt_screen());
        assert_eq!(screen(&term)[0], "abXd");
    }

    #[test]
    fn a_cursor_waiting_to_wrap_is_past_the_line_for_an_erase_and_a_tab_back() {
        // ED 0 keeps the character in the last column.
        let mut term = emulator(10, 4);
        term.write(b"0123456789\x1b[JX");
        assert_eq!(screen(&term)[..2], ["0123456789", "X"]);
        // It still erases the rows below.
        let mut term = emulator(10, 4);
        term.write(b"\r\nbelow\x1b[H0123456789\x1b[J");
        assert_eq!(screen(&term)[..2], ["0123456789", ""]);
        assert_eq!(term.cursor().col, 9);
        // CBT does nothing there, and goes back a tab stop anywhere else.
        let mut term = emulator(10, 4);
        term.write(b"0123456789\x1b[ZW");
        assert_eq!(screen(&term)[..2], ["0123456789", "W"]);
        term.write(b"\x1b[5G\x1b[ZV");
        assert_eq!(screen(&term)[1], "V");
    }

    #[test]
    fn erase_above_takes_the_first_row_when_the_cursor_is_on_the_second() {
        let mut term = emulator(10, 4);
        term.write(b"0123456789abcdef\x1b[2;3H\x1b[1J");
        assert_eq!(screen(&term)[..2], ["", "   def"]);
        assert!(!term.is_wrapped(2));
    }

    #[test]
    fn lines_scrolled_or_deleted_off_the_top_do_not_reach_the_scrollback() {
        let lines = b"line 0\r\nline 1\r\nline 2\r\nline 3\r\nline 4";
        // SU: xterm.js takes the lines out of the buffer.
        let mut term = emulator(10, 5);
        term.write(lines);
        term.write(b"\x1b[2S");
        assert_eq!(screen(&term), ["line 2", "line 3", "line 4", "", ""]);
        assert_eq!(term.scrollback_len(), 0);
        term.write(b"\x1b[9S");
        assert_eq!(screen(&term), ["", "", "", "", ""]);
        // DL on the first row, which leaves the cursor in the first column.
        let mut term = emulator(10, 5);
        term.write(lines);
        term.write(b"\x1b[1;4H\x1b[MX");
        assert_eq!(screen(&term), ["Xine 1", "line 2", "line 3", "line 4", ""]);
        assert_eq!(term.scrollback_len(), 0);
        // Rows under the region stay, and so does a region that starts lower.
        let mut term = emulator(10, 5);
        term.write(lines);
        term.write(b"\x1b[1;3r\x1b[S\x1b[r");
        assert_eq!(screen(&term), ["line 1", "line 2", "", "line 3", "line 4"]);
        term.write(b"\x1b[2;4r\x1b[S\x1b[r");
        assert_eq!(screen(&term), ["line 1", "", "line 3", "", "line 4"]);
        assert_eq!(term.scrollback_len(), 0);
        // A line feed on the last row still fills the scrollback.
        term.write(b"\x1b[5;1H\n");
        assert_eq!(term.scrollback_len(), 1);
    }

    #[test]
    fn a_keycap_keeps_its_emoji_selector() {
        let mut term = emulator(10, 2);
        term.write("1\u{FE0F}\u{20E3}x".as_bytes());
        let cells = term.styled_line(0).unwrap();
        assert_eq!(cells[0].text, "1\u{FE0F}\u{20E3}");
        assert_eq!((cells[0].width, cells[1].text.as_str()), (1, "x"));
    }

    #[test]
    fn a_restored_cursor_is_on_the_line_it_was_saved_on() {
        // xterm.js saves the cursor's line of the buffer: lines that scrolled away since
        // bring it back that many rows higher.
        let mut term = emulator(10, 3);
        term.write(b"a\r\nb\r\nc\x1b7\r\nd\r\ne\x1b8X");
        assert_eq!(screen(&term), ["cX", "d", "e"]);
        // Once its line has left the screen the cursor comes back to the first row.
        term.write(b"\r\n\r\n\r\nf\x1b8Y");
        assert_eq!(screen(&term), ["dY", "e", "f"]);
        // With the scrollback full no line is added to it, and the cursor returns to its row.
        let mut term = Emulator::new(
            EmulatorConfig {
                cols: 10,
                rows: 3,
                scrollback: 2,
            },
            &terminal_scheme(None, &[]).theme,
        );
        term.write(b"1\r\n2\r\n3\r\n4\r\n5\x1b7\r\n6\x1b8X");
        assert_eq!(screen(&term), ["4", "5", "6X"]);
    }

    #[test]
    fn a_narrower_screen_takes_a_wide_character_it_cuts_from_the_cursor_line() {
        let mut term = emulator(10, 3);
        term.write("ab中中中中".as_bytes());
        term.resize(7, 3);
        // Column 6 held the left half of the third one.
        assert_eq!(screen(&term)[0], "ab中中");
        let cells = term.styled_line(0).unwrap();
        assert_eq!((cells[6].text.as_str(), cells[6].width), ("", 1));
    }

    #[test]
    fn a_rewrap_below_the_cursor_leaves_it_on_its_row_of_the_screen() {
        // `Buffer._reflowSmaller`: with a scrollback for them, the lines move and the cursor's
        // row does not.
        let mut term = emulator(20, 6);
        term.write(b"line 0\r\nline 1\r\nline 2\r\nline 3\r\n");
        term.write(b"The quick brown fox jumps over the lazy dog and keeps running");
        term.write(b"\x1b[2;3H");
        term.resize(10, 6);
        term.write(b"#");
        assert_eq!(screen(&term)[1], "ju#ps over");
    }

    #[test]
    fn a_saved_cursor_follows_its_line_through_a_rewrap() {
        let mut term = emulator(20, 6);
        term.write(b"line 0\r\nline 1\r\nline 2\r\n");
        term.write(b"The quick brown fox jumps over the lazy dog and keeps running");
        term.write(b"\x1b7\r\nmore");
        term.resize(10, 6);
        term.write(b"\x1b8S");
        assert_eq!(screen(&term)[4..], ["gS", "more"]);
    }

    #[test]
    fn the_cursor_line_is_rewrapped_once_a_line_below_it_takes_more_rows() {
        // xterm.js finds the line it leaves to the program by a count the rows added below
        // have moved on (`Buffer._reflowSmaller`); corpus case
        // `resize-cursor-line-with-longer-below`.
        let mut term = emulator(20, 6);
        term.write(b"old 0\r\nold 1\r\nold 2\r\nold 3\r\nold 4\r\nold 5\r\n");
        term.write(b"The quick brown fox jumps over\r\nthe lazy dog and runs far away\r\n$ ");
        term.write(b"\x1b[3;5H");
        term.resize(12, 6);
        term.write(b"#");
        assert_eq!(
            screen(&term),
            [
                "own fox jump",
                "s over",
                "the #azy dog",
                " and runs fa",
                "r away",
                "$ "
            ]
        );
        // Nothing below it grows on the way back, so this time the line stays as it is.
        term.resize(20, 6);
        assert_eq!(
            screen(&term)[2..5],
            ["the #azy dog", " and runs fa", "r away"]
        );
    }

    #[test]
    fn rows_cut_from_the_bottom_take_the_end_of_a_wrapped_line_with_them() {
        let mut term = emulator(20, 6);
        term.write(b"The quick brown fox jumps over the lazy dog and runs\x1b[1;4H");
        term.resize(20, 2);
        term.resize(12, 4);
        // No row was added for a line that goes on below the screen.
        assert_eq!(screen(&term), ["The quick br", "jumps over t", "", ""]);
        assert_eq!(term.scrollback_len(), 0);
    }

    #[test]
    fn erase_display_scrolls_the_rows_down_to_the_last_one_with_text() {
        // xterm.js with `scrollOnEraseInDisplay`; corpus case `ed2-scrolls-the-text-only`.
        let mut term = emulator(20, 6);
        term.write(b"one\r\ntwo\r\n\x1b[5;3H\x1b[2J");
        assert_eq!(term.scrollback_len(), 2);
        assert_eq!(term.cursor().line, 2 + 4);
        // A screen without text stays where it is.
        term.write(b"\x1b[2J");
        assert_eq!(term.scrollback_len(), 2);
        term.write(b"c\x1b[2J");
        assert_eq!(term.scrollback_len(), 2 + 5);
    }

    #[test]
    fn a_packed_scrollback_reads_as_before_and_takes_what_comes_next() {
        let config = EmulatorConfig {
            cols: 40,
            rows: 5,
            scrollback: 2000,
        };
        let mut term = Emulator::new(config, &terminal_scheme(None, &[]).theme);
        for line in 0..1000 {
            term.write(format!("\x1b[3{}mline {line}\x1b[0m of the log\r\n", line % 8).as_bytes());
        }
        let before = (
            term.buffer_text(),
            term.styled_line(300),
            term.content_generation(),
        );
        // A thousand lines are three blocks of 256 rows and a rest that stays as it is.
        assert!(term.compact_scrollback(1), "more than one block to pack");
        let mut blocks = 1;
        while term.compact_scrollback(1) {
            blocks += 1;
        }
        assert!((2..=4).contains(&blocks), "{blocks} blocks");
        assert!(
            !term.compact_scrollback(usize::MAX),
            "nothing is left to pack"
        );
        let after = (
            term.buffer_text(),
            term.styled_line(300),
            term.content_generation(),
        );
        assert_eq!(before, after);

        // Output, a rewrap and a search go on over packed rows.
        term.write(b"one more\r\n");
        assert_eq!(term.scrollback_len(), 997);
        term.resize(20, 5);
        term.resize(40, 5);
        assert_eq!(line_text(&term, 300).unwrap(), "line 300 of the log");
        assert!(
            term.buffer_text()
                .ends_with("line 999 of the log\none more\n")
        );
    }

    /// The engine has no overline: the emulator keeps it in a bit of the style's flags that
    /// the engine leaves alone.
    #[test]
    fn an_overline_is_drawn_where_it_was_written_and_goes_where_the_pen_goes() {
        let mut term = emulator(20, 4);
        let overlined = |term: &Emulator, row: usize| -> String {
            term.styled_line(term.scrollback_len() + row)
                .unwrap()
                .iter()
                .map(|cell| if cell.style.overline { '^' } else { '.' })
                .collect::<String>()
                .trim_end_matches('.')
                .to_string()
        };
        term.write(b"a\x1b[1;53;31mbc\x1b[55md\x1b[53me\x1b[0mf\x1b[6mg");
        assert_eq!(overlined(&term, 0), ".^^.^");
        let cells = term.styled_line(term.scrollback_len()).unwrap();
        assert!(cells[1].style.bold && cells[1].style.fg == CellColor::Palette(1));
        assert!(cells[4].style.bold && !cells[5].style.bold);
        // SGR 6 is no blinking in xterm.js, and no overline here.
        assert!(!cells[6].style.blink && !cells[6].style.overline);

        // The pen is saved and restored with it, and the alternate screen starts with it.
        term.write(b"\r\n\x1b[53m\x1b7\x1b[0mx\x1b8y\x1b[?1049hz\x1b[?1049l");
        // The restored pen wrote `y` over the `x`.
        assert_eq!(overlined(&term, 1), "^");
        // Erased cells take the pen's background and nothing else of it.
        term.write(b"\r\n\x1b[53m\x1b[44mgone\x1b[2K\x1b[5X\x1b[0m\r");
        assert_eq!(overlined(&term, 2), "");
        // A rewrap takes it along, and a snapshot writes it out and reads it back.
        term.write(b"\x1b[53mlong \x1b[0m\r\n");
        term.resize(3, 4);
        term.resize(20, 4);
        let lines = |term: &Emulator| -> Vec<String> {
            (0..term.length())
                .map(|line| {
                    term.styled_line(line)
                        .unwrap()
                        .iter()
                        .map(|cell| if cell.style.overline { '^' } else { '.' })
                        .collect::<String>()
                        .trim_end_matches('.')
                        .to_string()
                })
                .filter(|line| !line.is_empty())
                .collect()
        };
        assert_eq!(lines(&term), [".^^.^", "^", "^^^^^"]);
        let snapshot = crate::serialize::snapshot(&term, None).unwrap();
        let mut restored = emulator(20, 4);
        restored.write(snapshot.as_bytes());
        assert_eq!(lines(&restored), [".^^.^", "^", "^^^^^"]);
    }

    /// A Sixel image of one color.
    fn sixel_image(width: usize, height: usize) -> String {
        let mut text = format!("\x1bPq\"1;1;{width};{height}#0;2;100;0;0");
        for _ in 0..height.div_ceil(6) {
            text += &format!("#0!{width}~-");
        }
        text + "\x1b\\"
    }

    /// A PNG of one color, written without compression.
    fn png(width: u32, height: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &byte in bytes {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            let body = [kind.as_slice(), data].concat();
            out.extend_from_slice(&body);
            out.extend(crc(&body).to_be_bytes());
        }
        // Each row: the filter (none), then its pixels.
        let row = [vec![0], [200, 60, 60].repeat(width as usize)].concat();
        let rows = row.repeat(height as usize);
        let mut data = vec![0x78, 0x01];
        let mut blocks = rows.chunks(0xFFFF).peekable();
        while let Some(block) = blocks.next() {
            data.push(u8::from(blocks.peek().is_none()));
            data.extend((block.len() as u16).to_le_bytes());
            data.extend((!(block.len() as u16)).to_le_bytes());
            data.extend_from_slice(block);
        }
        let (mut low, mut high) = (1u32, 0u32);
        for &byte in &rows {
            low = (low + u32::from(byte)) % 65521;
            high = (high + low) % 65521;
        }
        data.extend((high << 16 | low).to_be_bytes());
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let header = [
            width.to_be_bytes().as_slice(),
            height.to_be_bytes().as_slice(),
            &[8, 2, 0, 0, 0],
        ]
        .concat();
        chunk(&mut out, b"IHDR", &header);
        chunk(&mut out, b"IDAT", &data);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    fn iterm_image(width: u32, height: u32, arguments: &str) -> String {
        use base64::Engine;
        let file = base64::engine::general_purpose::STANDARD.encode(png(width, height));
        format!("\x1b]1337;File=inline=1{arguments}:{file}\x07")
    }

    fn kitty_png(width: u32, height: u32, keys: &str) -> String {
        use base64::Engine;
        let file = base64::engine::general_purpose::STANDARD.encode(png(width, height));
        let chunks: Vec<&str> = file
            .as_bytes()
            .chunks(4096)
            .map(|chunk| std::str::from_utf8(chunk).unwrap())
            .collect();
        let mut text = String::new();
        for (index, chunk) in chunks.iter().enumerate() {
            let more = u8::from(index + 1 < chunks.len());
            let keys = if index == 0 {
                format!("a=T,f=100,q=2{keys},")
            } else {
                String::new()
            };
            text += &format!("\x1b_G{keys}m={more};{chunk}\x1b\\");
        }
        text
    }

    /// Where the cursor is after `image` came on the second row of a screen of 80 by 24,
    /// first row and column 0, and the buffer line the image starts on.
    fn after_image(cell: (f64, f64), image: &str) -> ((usize, usize), usize) {
        let mut term = emulator(80, 24);
        term.set_cell_size(cell.0, cell.1);
        term.write(b"$ show\r\n");
        term.write(image.as_bytes());
        assert_eq!(term.pictures().len(), 1);
        let cursor = term.cursor();
        let (line, ..) = shown_pictures(&term).unwrap();
        ((cursor.line, cursor.col), line)
    }

    /// xterm.js's image addon gives an image at the size of its pixels `ceil(pixels / cell)`
    /// rows and columns, with the cell as it is drawn (`ImageStorage.addImage`: `cols`,
    /// `rows`), and leaves the cursor on the last row: in the image's first column after a
    /// Sixel image, in the first column after the image otherwise (`cursorPos`, and
    /// `KittyGraphicsHandler._decodeAndDisplay`). On a display scaled by two a cell is often
    /// half a pixel short of a whole number, 19.5 pixels here; the engine counts with 20.
    #[test]
    fn an_image_ends_on_the_last_row_it_reaches_into_when_a_cell_is_not_whole_pixels() {
        const HALF: (f64, f64) = (8.0, 19.5);
        // 120 pixels are 6.15 rows: the image reaches into a seventh.
        assert_eq!(after_image(HALF, &sixel_image(240, 120)), ((7, 0), 1));
        // 78 pixels are four rows, and no more.
        assert_eq!(after_image(HALF, &sixel_image(240, 78)), ((4, 0), 1));
        // 160 pixels are 8.2 rows.
        assert_eq!(after_image(HALF, &iterm_image(320, 160, "")), ((9, 40), 1));
        assert_eq!(after_image(HALF, &kitty_png(320, 160, "")), ((9, 40), 1));
        // With cells of whole pixels the engine counts as the addon does.
        const WHOLE: (f64, f64) = (8.0, 20.0);
        assert_eq!(after_image(WHOLE, &sixel_image(240, 120)), ((6, 0), 1));
        assert_eq!(after_image(WHOLE, &iterm_image(320, 160, "")), ((8, 40), 1));
        assert_eq!(after_image(WHOLE, &kitty_png(320, 160, "")), ((8, 40), 1));
        // Columns too: 320 pixels are 37.6 columns of 8.5.
        const NARROW: (f64, f64) = (8.5, 20.0);
        assert_eq!(after_image(NARROW, &sixel_image(240, 120)), ((6, 0), 1));
        assert_eq!(
            after_image(NARROW, &iterm_image(320, 160, "")),
            ((8, 38), 1)
        );
        assert_eq!(after_image(NARROW, &kitty_png(320, 160, "")), ((8, 38), 1));
        // A third of a pixel, as on a display scaled by one and a half: 58 pixels are three
        // rows of 58/3.
        assert_eq!(
            after_image((8.0, 58.0 / 3.0), &sixel_image(8, 60)),
            ((4, 0), 1)
        );
        assert_eq!(
            after_image((8.0, 58.0 / 3.0), &kitty_png(8, 58, "")),
            ((3, 1), 1)
        );
    }

    #[test]
    fn an_image_sized_in_cells_or_told_to_leave_the_cursor_keeps_the_engines_count() {
        const HALF: (f64, f64) = (8.0, 19.5);
        // kitty's `c` and `r`: the image is stretched over the cells.
        assert_eq!(
            after_image(HALF, &kitty_png(320, 160, ",c=20,r=5")),
            ((5, 20), 1)
        );
        // `C=1`: the cursor stays. The addon knows no `doNotMoveCursor` of iTerm2's.
        assert_eq!(after_image(HALF, &kitty_png(320, 160, ",C=1")), ((1, 0), 1));
        assert_eq!(
            after_image(HALF, &iterm_image(320, 160, ";doNotMoveCursor=1")),
            ((9, 40), 1)
        );
        // An iTerm2 image given a size in cells covers them.
        assert_eq!(
            after_image(
                HALF,
                &iterm_image(320, 160, ";width=20;height=5;preserveAspectRatio=0")
            ),
            ((5, 20), 1)
        );
    }

    #[test]
    fn the_rows_an_image_reaches_into_scroll_the_screen_as_its_other_rows_do() {
        let mut term = emulator(80, 8);
        term.set_cell_size(8.0, 19.5);
        term.write(b"one\r\ntwo\r\nthree\r\n");
        // Seven rows from the fourth row of eight: two scroll away, and the text after the
        // image is on the row below its last.
        term.write(sixel_image(240, 120).as_bytes());
        term.write(b"\r\nafter");
        assert_eq!(term.scrollback_len(), 3);
        assert_eq!(shown_pictures(&term), Some((3, 0, 30, 7)));
        assert_eq!(term.pictures()[0].line, 9);
        let cursor = term.cursor();
        assert_eq!((cursor.line, cursor.col), (10, 5));
        assert_eq!(line_text(&term, 10).unwrap(), "after");
        // The image arrives in pieces as well as in one.
        let mut pieces = emulator(80, 8);
        pieces.set_cell_size(8.0, 19.5);
        pieces.write(b"one\r\ntwo\r\nthree\r\n");
        for piece in sixel_image(240, 120).as_bytes().chunks(7) {
            pieces.write(piece);
        }
        pieces.write(b"\r\nafter");
        assert_eq!(screen(&pieces), screen(&term));
        assert_eq!(pieces.cursor(), term.cursor());
    }
    #[test]
    fn a_write_is_told_how_many_new_rows_it_may_bring() {
        let rows = |cols: u16| NEW_ROW_BYTES / (usize::from(cols) * CELL_BYTES);
        let mut term = emulator(137, 4);
        // An empty scrollback takes new memory for every row that scrolls into it.
        assert_eq!(term.new_rows_per_write(), Some(rows(137)));
        assert_eq!(rows(137), 119);
        let lines = |term: &mut Emulator, count: usize| {
            for n in 0..count {
                term.write(format!("{n}\r\n").as_bytes());
            }
        };
        lines(&mut term, 50);
        assert_eq!(term.scrollback_len(), 47);
        assert_eq!(term.new_rows_per_write(), Some(119));
        // Full: the oldest row's memory goes to the newest.
        lines(&mut term, 60);
        assert_eq!(term.scrollback_len(), 100);
        assert_eq!(term.new_rows_per_write(), None);
        // Packed rows gave their memory back: until the last of them is trimmed, a new row
        // needs its own.
        while term.compact_scrollback(1) {}
        assert_eq!(term.new_rows_per_write(), Some(119));
        lines(&mut term, 99);
        assert_eq!(term.new_rows_per_write(), Some(119));
        lines(&mut term, 1);
        assert_eq!(term.new_rows_per_write(), None);
        // A full-screen program scrolls nothing into the scrollback.
        while term.compact_scrollback(1) {}
        term.write(b"\x1b[?1049h");
        assert_eq!(term.new_rows_per_write(), None);
        term.write(b"\x1b[?1049l");
        assert_eq!(term.new_rows_per_write(), Some(119));
        // A cleared scrollback fills again; the number follows the width.
        lines(&mut term, 100);
        assert_eq!(term.new_rows_per_write(), None);
        term.clear();
        assert_eq!(term.new_rows_per_write(), Some(119));
        term.resize(80, 4);
        assert_eq!(term.new_rows_per_write(), Some(rows(80)));
        term.resize(4000, 4);
        assert_eq!(term.new_rows_per_write(), Some(MIN_NEW_ROWS));
        // Without a scrollback there is nothing to fill.
        let mut none = Emulator::new(
            EmulatorConfig {
                cols: 80,
                rows: 4,
                scrollback: 0,
            },
            &terminal_scheme(None, &[]).theme,
        );
        lines(&mut none, 10);
        assert_eq!(none.new_rows_per_write(), None);
    }
}
