//! A terminal on a Rex server as a byte transport (`server/src/rex/terminal.ts`): what a
//! window types goes out as write requests, and the terminal's output comes in on a data
//! connection of its own.
//!
//! The output stream opens with a snapshot in a format made for Ghostty. The transport steps
//! over it and draws the screen from the server's rendering as escape sequences instead,
//! once the terminal has been silent for a moment, so that the rendering and the output that
//! follows it fit together.
//!
//! [`RexTerminal::channels`] speaks `muxus_core::stream`: input of bytes, resize and close,
//! events of bytes. The events end when the terminal does, and [`RexTerminal::ending`] then
//! says how: the stream itself never carries an exit, because a Rex terminal's end has more
//! to say than a code.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Weak};
use std::time::Duration;

use muxus_core::js;
use muxus_core::stream::{
    BreakOutcome, TransportChannels, TransportEvent, TransportFeedback, TransportInput,
};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::Instant;

use crate::control::RexControl;
use crate::data_stream::{RexDataEvent, RexDataStream};
use crate::names::{plain_title, program_name, title_by_program};
use crate::program_status::live_status_reports;
use crate::protocol::{
    DATA_CLOSE_BLOCK_CLOSED, REX_DATA_PROTOCOL, REX_OPEN_URL_ACTION, RexClientReply,
    RexClientRequest, RexClientRequestKind, RexDial, RexError, RexSessionEvent, RexStreamMessage,
};
use crate::terminal_attach::{RexAttachError, RexTerminalOptions, find_terminal};

/// How long a terminal must stay silent after its screen was read for the reading to count as current.
const SETTLE: Duration = Duration::from_millis(60);
/// A terminal that never falls silent is drawn from the last reading after this many.
const SCREEN_READINGS: u32 = 4;
/// One part of a screen reading; the server's limit for a reply is 960 KiB.
const SCREEN_PAGE_BYTES: usize = 512 * 1024;
/// Scrollback beyond this is left on the server: the newest end of it is what a window shows.
const SCREEN_TAIL_BYTES: usize = 3 * 1024 * 1024;
/// Input larger than this goes out in several requests, each well under the server's message limit.
const INPUT_CHUNK_CHARS: usize = 64 * 1024;
/// A full reset: the screen, the scrollback and every mode, before the server's rendering draws them anew.
const RESET: &str = "\x1bc";

/// Leaving the alternate screen: `CSI ? … l` naming mode 47, 1047 or 1049.
static LEAVES_ALTERNATE_SCREEN: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r"(?-u)\x1b\[\?(?:[0-9]+;)*(?:1049|1047|47)(?:;[0-9]+)*l")
        .expect("the pattern of leaving the alternate screen")
});
static ENTERS_ALTERNATE_SCREEN: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\x1b\[\?(?:[0-9]+;)*(?:1049|1047|47)(?:;[0-9]+)*h")
        .expect("the pattern of entering the alternate screen")
});
/// The longest such sequence worth looking for across two chunks.
const SEQUENCE_CARRY: usize = 32;

/// How long a terminal whose program ended waits for the server to take it out of its session.
const EXIT_TIDY: Duration = Duration::from_millis(500);
/// How long the stream has to say how a program ended once the server reports its terminal closed.
const EXIT_WORD: Duration = Duration::from_millis(250);
/// Changes that follow one another faster than this are told as one.
const CHANGE_GAP: Duration = Duration::from_millis(250);
/// A link longer than this is not one a person can judge before it opens.
const MAX_OPEN_URL_CHARS: usize = 2048;
/// How long a link is remembered for the window's answer. The server stops waiting for one before that.
const OPEN_ANSWER: Duration = Duration::from_secs(30);
/// Output chunks waiting for the window; past them the terminal's stream is not read.
const CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEndReason {
    Completed,
    Failed,
    Disconnected,
}

/// How a session ended, where a transport knows more than that it closed (`TerminalEnding`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEnding {
    pub reason: TerminalEndReason,
    /// The exit status of the program the session ran.
    pub code: Option<i32>,
    pub message: Option<String>,
}

impl TerminalEnding {
    fn completed(code: Option<i32>) -> Self {
        Self {
            reason: TerminalEndReason::Completed,
            code,
            message: None,
        }
    }

    fn disconnected(message: impl Into<String>) -> Self {
        Self {
            reason: TerminalEndReason::Disconnected,
            code: None,
            message: Some(message.into()),
        }
    }

    /// How a terminal ends that the server closed without a program's exit to tell of.
    fn gone() -> Self {
        Self {
            reason: TerminalEndReason::Completed,
            code: None,
            message: Some("The terminal was closed on the Rex server.".into()),
        }
    }
}

/// What a terminal's server tells the window that shows it, between attaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexTerminalNotice {
    /// The session has another name: a person renamed it, or a program in it did.
    Renamed { name: String },
    /// Something the lists show of the session changed: a name, a window, a terminal's title
    /// or program, what a program reports.
    Changed,
    /// A program asked for a link to be opened where the person sits, with `rex open` or
    /// through `$BROWSER`. It waits for [`RexTerminal::answer_open`].
    Open { id: String, url: String },
}

/// The colors a window draws a terminal in (`TerminalColors`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RexColors {
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor: Option<String>,
    /// Palette entries by index.
    pub palette: Vec<(u8, String)>,
}

/// The server's refusals in words that say what to do about them.
pub fn describe_failure(error: RexError) -> RexError {
    if error.is(&["session_not_found"]) {
        return RexError::new(
            "This session no longer exists on the Rex server.",
            error.code,
        );
    }
    if error.is(&["method_not_found", "not_supported", "revision_too_low"]) {
        return RexError::new(
            format!(
                "This Rex server is too old for Muxus ({}). Update Rex on the host.",
                error.message
            ),
            error.code,
        );
    }
    error
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Default)]
struct SizeState {
    /// The size this window wants, and the one the terminal has.
    wanted: (u32, u32),
    actual: Option<(u32, u32)>,
    sizing: bool,
    stale: bool,
}

#[derive(Debug, Default)]
struct ColorState {
    /// The window's colors, sent one request at a time with the newest winning.
    next: Option<RexColors>,
    coloring: bool,
}

struct Shared {
    control: RexControl,
    session_id: String,
    block_id: String,
    name: Mutex<Option<String>>,
    closed: AtomicBool,
    ending: Mutex<Option<TerminalEnding>>,
    events: async_channel::Sender<TransportEvent>,
    notices: async_channel::Sender<RexTerminalNotice>,
    /// A window took the notices: without one nobody could be asked about a link.
    listening: AtomicBool,
    feedback: TransportFeedback,
    size: Mutex<SizeState>,
    size_done: Notify,
    colors: Mutex<ColorState>,
    /// Links the window was asked to open and has not answered for yet, and until when.
    opening: Mutex<HashMap<String, Instant>>,
    tasks: Mutex<Vec<tokio::task::AbortHandle>>,
    runtime: tokio::runtime::Handle,
}

impl Shared {
    fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// End the terminal for the window: `None` lets it go while its program runs on.
    fn finish(&self, end: Option<TerminalEnding>) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        *lock(&self.ending) = end;
        self.control.close();
        self.feedback.close();
        // What was put out before the end is still read; nothing follows it.
        self.events.close();
        self.notices.close();
        lock(&self.opening).clear();
        self.size_done.notify_waiters();
        for task in lock(&self.tasks).drain(..) {
            task.abort();
        }
    }

    fn fail(&self, error: RexError) {
        self.finish(Some(TerminalEnding {
            reason: TerminalEndReason::Failed,
            code: None,
            message: Some(error.message),
        }));
    }

    fn notify(&self, notice: RexTerminalNotice) {
        let _ = self.notices.try_send(notice);
    }

    /// Make the terminal this window's size. A terminal follows the client that owns it, so
    /// the window takes it: the last one resized or typed into wins.
    async fn claim_size(&self) -> Result<(), RexError> {
        let under_way = {
            let mut size = lock(&self.size);
            // Whether a claim is under way decides, not what an earlier one left behind: one
            // that failed while another waited leaves its size marked stale.
            if size.sizing {
                size.stale = true;
                true
            } else {
                size.sizing = true;
                false
            }
        };
        if under_way {
            loop {
                let done = self.size_done.notified();
                let sizing = lock(&self.size).sizing;
                if !sizing || self.closed() {
                    return Ok(());
                }
                done.await;
            }
        }
        let result = async {
            loop {
                let (cols, rows) = {
                    let mut size = lock(&self.size);
                    size.stale = false;
                    size.wanted
                };
                self.control
                    .request(
                        "session.own_block",
                        Some(json!({
                            "session_id": self.session_id,
                            "block_ids": [self.block_id],
                            "mode": "take",
                        })),
                    )
                    .await?;
                self.control
                    .terminal(
                        &self.session_id,
                        &self.block_id,
                        "resize",
                        json!({ "columns": cols, "rows": rows }),
                    )
                    .await?;
                let again = {
                    let mut size = lock(&self.size);
                    size.actual = Some((cols, rows));
                    size.stale
                };
                if !again || self.closed() {
                    return Ok(());
                }
            }
        }
        .await;
        lock(&self.size).sizing = false;
        self.size_done.notify_waiters();
        result
    }

    fn size_differs(&self) -> bool {
        let size = lock(&self.size);
        size.actual.is_some_and(|actual| actual != size.wanted)
    }

    /// Send what a window typed, one request at a time: the server runs writes side by side.
    async fn send_input(&self, text: &str) {
        if text.is_empty() || self.closed() {
            return;
        }
        // Another client resized the terminal meanwhile: typing here takes it back.
        if self.size_differs() {
            let _ = self.claim_size().await;
        }
        for chunk in input_chunks(text) {
            if self.closed() {
                return;
            }
            let sent = self
                .control
                .terminal(
                    &self.session_id,
                    &self.block_id,
                    "write",
                    json!({ "data": chunk }),
                )
                .await;
            if let Err(error) = sent {
                if error.is(&["not_found", "session_not_found"]) {
                    self.finish(Some(TerminalEnding::gone()));
                } else if !error.is_connection() {
                    self.fail(describe_failure(error));
                }
                return;
            }
        }
    }
}

/// `text` in pieces of at most [`INPUT_CHUNK_CHARS`] UTF-16 units, never between the two
/// halves of a character outside the basic plane.
fn input_chunks(text: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (at, character) in text.char_indices() {
        let width = character.len_utf16();
        if units + width > INPUT_CHUNK_CHARS {
            chunks.push(&text[start..at]);
            start = at;
            units = 0;
        }
        units += width;
    }
    if start < text.len() {
        chunks.push(&text[start..]);
    }
    chunks
}

/// Bytes to text as they arrive (`StringDecoder`): a character cut by the end of a chunk
/// waits for its rest, and bytes that are no text become the replacement character.
#[derive(Debug, Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn write(&mut self, data: &[u8]) -> String {
        self.pending.extend_from_slice(data);
        let mut text = String::new();
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    rest = &[];
                    break;
                }
                Err(error) => {
                    let (valid, after) = rest.split_at(error.valid_up_to());
                    text.push_str(std::str::from_utf8(valid).unwrap_or_default());
                    match error.error_len() {
                        Some(length) => {
                            text.push('\u{fffd}');
                            rest = &after[length..];
                        }
                        None => {
                            rest = after;
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        text
    }
}

/// What of a terminal's own events shows in a list, by the event's name.
fn shown_of(name: &str, fields: &Map<String, Value>) -> Option<String> {
    match name {
        "title_changed" => {
            // As a list shows it: a spinner that turns ahead of a title is no other title.
            Some(format!(
                "{}\n{}",
                plain_title(fields.get("title")).unwrap_or_default(),
                if title_by_program(fields.get("owner")) {
                    "program"
                } else {
                    ""
                }
            ))
        }
        "pwd_changed" => Some(
            fields
                .get("pwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        "process_changed" => {
            let foreground = fields.get("foreground");
            Some(format!(
                "{}\n{}",
                program_name(foreground).unwrap_or_default(),
                foreground
                    .and_then(|foreground| foreground.get("cwd"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ))
        }
        _ => None,
    }
}

/// Where a terminal's reports are filed among what it last showed, by the report's id.
const STATUS_KEY: &str = "status:";

/// What a program's report says apart from how far along it is. Progress alone is no news:
/// a list that is on screen reads it at its own pace.
fn status_shown(record: Option<&Value>) -> String {
    ["state", "kind", "effective_app", "app", "title", "msg"]
        .iter()
        .map(|field| {
            record
                .and_then(|record| record.get(field))
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The future in `slot`, or one that never settles while there is none.
async fn slot<T>(slot: &mut Option<Boxed<T>>) -> T {
    match slot {
        Some(future) => future.await,
        None => std::future::pending().await,
    }
}

async fn next_event(stream: &Option<RexDataStream>) -> Option<RexDataEvent> {
    match stream {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

async fn until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

/// Why a screen is being drawn, which decides what a failure means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Draw {
    /// The attach itself.
    First,
    /// The stream broke and was opened again.
    Restart,
    /// A full-screen program left and the screen behind it is drawn.
    Again,
}

/// A reading of the screen as it came back, and why it was taken.
type Reading = (Draw, Result<Option<Drawn>, RexError>);

struct Drawn {
    screen: String,
    /// How much output had been seen when the reading was taken.
    cut: u64,
    reports: String,
}

enum Inbox {
    Event(RexSessionEvent),
    ControlClosed(String),
}

struct Actor {
    shared: Arc<Shared>,
    dial: RexDial,
    inbox: mpsc::UnboundedReceiver<Inbox>,
    stream: Option<RexDataStream>,
    /// How the program ended, from when it did until the terminal is let go.
    exit: Option<TerminalEnding>,
    // Drawing the screen: output is held back while a reading is under way.
    drawing: bool,
    held: Vec<u8>,
    /// Bytes of program output seen on the current stream.
    seen: Arc<AtomicU64>,
    /// The screen was drawn while a full-screen program had it; the screen behind is drawn when it leaves.
    behind_alternate: bool,
    carry: Vec<u8>,
    restarts: u32,
    /// What each terminal of the session last showed in a list, by the event that said so.
    shown: HashMap<String, HashMap<String, String>>,
    change_timer: Option<Instant>,
    change_waiting: bool,
    gone_timer: Option<Instant>,
    draw: Option<Boxed<Reading>>,
    reopen: Option<Boxed<Result<RexDataStream, RexError>>>,
    tidy: Option<Boxed<()>>,
    first: Option<oneshot::Sender<Result<(), RexError>>>,
}

async fn open_stream(
    shared: Arc<Shared>,
    dial: RexDial,
    seen: Arc<AtomicU64>,
) -> Result<RexDataStream, RexError> {
    let answer = shared
        .control
        .request(
            "data.connect",
            Some(json!({
                "session_id": shared.session_id,
                "block_id": shared.block_id,
                "data_ref_id": "terminal",
                "subprotocol": REX_DATA_PROTOCOL,
            })),
        )
        .await?;
    let ticket = answer
        .get("ticket")
        .and_then(Value::as_str)
        .unwrap_or_default();
    seen.store(0, Ordering::SeqCst);
    let stream = RexDataStream::open(&dial, ticket).await?;
    if !shared.closed() {
        stream.live().await;
    }
    Ok(stream)
}

/// What the rendering restores besides the cells. The palette is left out: the window keeps
/// its own colors.
fn format_args() -> Value {
    json!({
        "format": "vt",
        "unwrap": true,
        "extra_charsets": true,
        "extra_cursor": true,
        "extra_hyperlink": true,
        "extra_keyboard": true,
        "extra_kitty_keyboard": true,
        "extra_modes": true,
        "extra_protection": true,
        "extra_pwd": true,
        "extra_scrolling_region": true,
        "extra_style": true,
        "extra_tabstops": true,
        "max_bytes": SCREEN_PAGE_BYTES,
    })
}

/// The screen and scrollback as escape sequences, and how much output had been seen when
/// the server had taken the reading.
async fn read_screen(shared: &Shared, seen: &AtomicU64) -> Result<(String, u64), RexError> {
    let first = shared
        .control
        .terminal(
            &shared.session_id,
            &shared.block_id,
            "format",
            format_args(),
        )
        .await?;
    let cut = seen.load(Ordering::SeqCst);
    let head = first
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let Some(id) = first.get("id").filter(|id| !id.is_null()).cloned() else {
        return Ok((head, cut));
    };
    if first.get("eof").and_then(Value::as_bool) == Some(true) {
        return Ok((head, cut));
    }
    let head_bytes = head.len();
    let total = first
        .get("total")
        .and_then(Value::as_u64)
        .map(|total| total as usize)
        .unwrap_or(head_bytes);
    // A long scrollback keeps its newest end: the head carries the modes, the tail the screen.
    let skip = total.saturating_sub(head_bytes) > SCREEN_TAIL_BYTES;
    let mut offset = if skip {
        total - SCREEN_TAIL_BYTES
    } else {
        head_bytes
    };
    let mut rest = String::new();
    while offset < total {
        let page = shared
            .control
            .terminal(
                &shared.session_id,
                &shared.block_id,
                "blob_read",
                json!({ "id": id, "offset": offset, "max_bytes": SCREEN_PAGE_BYTES }),
            )
            .await?;
        let data = page.get("data").and_then(Value::as_str).unwrap_or_default();
        if data.is_empty() {
            break;
        }
        rest.push_str(data);
        offset += data.len();
        if page.get("eof").and_then(Value::as_bool) == Some(true) {
            break;
        }
    }
    if !skip {
        return Ok((head + &rest, cut));
    }
    // Both cuts fall on a line end, and colors do not run across the gap.
    let kept_head = match head.rfind("\r\n") {
        Some(end) => &head[..end + 2],
        None => "",
    };
    let kept_rest = match rest.find("\r\n") {
        Some(start) => &rest[start + 2..],
        None => &rest,
    };
    Ok((format!("{kept_head}\x1b[0m{kept_rest}"), cut))
}

/// Read the terminal as the server has it. Output that arrived before the reading is part of
/// it; output after it follows. Which is which is only certain when nothing arrived around
/// the reading, so a busy terminal is read again, a few times at most.
async fn read_drawing(
    shared: Arc<Shared>,
    seen: Arc<AtomicU64>,
) -> Result<Option<Drawn>, RexError> {
    let mut screen = String::new();
    let mut cut = 0;
    for reading in 1..=SCREEN_READINGS {
        if shared.closed() {
            return Ok(None);
        }
        let before = seen.load(Ordering::SeqCst);
        (screen, cut) = read_screen(&shared, &seen).await?;
        if reading == SCREEN_READINGS {
            break;
        }
        tokio::time::sleep(SETTLE).await;
        if seen.load(Ordering::SeqCst) == before {
            cut = before;
            break;
        }
    }
    if shared.closed() {
        return Ok(None);
    }
    // The rendering holds what the programs printed, not what they reported about themselves.
    // A window draws the screen after a reset, which takes what it knew of the programs with
    // it, and one that attaches while a program waits for the person has never heard of it.
    let status = shared
        .control
        .terminal(
            &shared.session_id,
            &shared.block_id,
            "program_status",
            json!({}),
        )
        .await
        .ok();
    let reports = live_status_reports(
        status
            .as_ref()
            .and_then(|status| status.get("records"))
            .and_then(Value::as_array)
            .map(Vec::as_slice),
    );
    if shared.closed() {
        return Ok(None);
    }
    Ok(Some(Drawn {
        screen,
        cut,
        reports,
    }))
}

/// Hand output to the window, waiting while it is behind.
async fn emit(shared: &Shared, data: Vec<u8>) {
    if shared.closed() || data.is_empty() {
        return;
    }
    let _ = shared.events.send(TransportEvent::Data(data)).await;
}

impl Actor {
    fn start_draw(&mut self, why: Draw) {
        self.drawing = true;
        let shared = self.shared.clone();
        let seen = self.seen.clone();
        self.draw = Some(Box::pin(
            async move { (why, read_drawing(shared, seen).await) },
        ));
    }

    async fn run(mut self) {
        while !self.shared.closed() {
            let deadline = match (self.change_timer, self.gone_timer) {
                (Some(change), Some(gone)) => Some(change.min(gone)),
                (change, gone) => change.or(gone),
            };
            tokio::select! {
                event = next_event(&self.stream) => self.stream_event(event).await,
                item = self.inbox.recv() => match item {
                    Some(Inbox::Event(event)) => self.session_event(event),
                    Some(Inbox::ControlClosed(reason)) => {
                        self.shared.finish(Some(TerminalEnding::disconnected(reason)));
                    }
                    None => break,
                },
                (why, drawn) = slot(&mut self.draw) => {
                    self.draw = None;
                    self.drawn(why, drawn).await;
                }
                opened = slot(&mut self.reopen) => {
                    self.reopen = None;
                    match opened {
                        Ok(stream) => {
                            self.stream = Some(stream);
                            self.start_draw(Draw::Restart);
                        }
                        Err(error) => self.restart_failed(error),
                    }
                }
                () = slot(&mut self.tidy) => {
                    self.tidy = None;
                    self.shared.finish(self.exit.clone());
                }
                () = until(deadline) => self.timers(),
            }
        }
    }

    fn timers(&mut self) {
        let now = Instant::now();
        if self.gone_timer.is_some_and(|at| at <= now) {
            self.gone_timer = None;
            self.shared
                .finish(Some(self.exit.clone().unwrap_or_else(TerminalEnding::gone)));
            return;
        }
        if self.change_timer.is_some_and(|at| at <= now) {
            self.change_timer = None;
            if self.change_waiting {
                self.change_waiting = false;
                self.changed();
            }
        }
    }

    // --- Output --------------------------------------------------------------

    async fn stream_event(&mut self, event: Option<RexDataEvent>) {
        match event {
            Some(RexDataEvent::Output(data)) => {
                self.seen.fetch_add(data.len() as u64, Ordering::SeqCst);
                if self.drawing {
                    self.held.extend_from_slice(&data);
                    return;
                }
                let watch = self.behind_alternate.then(|| data.clone());
                emit(&self.shared, data).await;
                if let Some(data) = watch {
                    self.watch_alternate_screen(&data);
                }
            }
            Some(RexDataEvent::Message(message)) => self.message(&message),
            Some(RexDataEvent::Closed { code, reason }) => self.stream_closed(code, &reason),
            None => self.stream_closed(1006, ""),
        }
    }

    fn message(&mut self, message: &RexStreamMessage) {
        match message.get("type").and_then(Value::as_str) {
            Some("resize") => {
                let number = |key: &str| message.get(key).and_then(Value::as_u64);
                if let (Some(cols), Some(rows)) = (number("cols"), number("rows")) {
                    lock(&self.shared.size).actual = Some((cols as u32, rows as u32));
                }
            }
            Some("child_exited") => {
                let code = message
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .map(|code| code as i32);
                self.exited(TerminalEnding::completed(code));
            }
            _ => {}
        }
    }

    /// The program in the terminal ended. The server takes such a terminal out of its
    /// session, but one whose program ends in the moment a window attaches is left there
    /// with nothing running in it, listed like any other and attached to again by the tab
    /// that reconnects. So the terminal is closed from here as well, which changes nothing
    /// where the server already did, and the tab is told once that is through.
    fn exited(&mut self, end: TerminalEnding) {
        if self.shared.closed() || self.exit.is_some() {
            return;
        }
        self.exit = Some(end);
        let shared = self.shared.clone();
        self.tidy = Some(Box::pin(async move {
            let tidied = shared.control.request(
                "block.close",
                Some(json!({ "session_id": shared.session_id, "block_id": shared.block_id })),
            );
            let _ = tokio::time::timeout(EXIT_TIDY, tidied).await;
        }));
    }

    /// The screen as the server has it arrived, or did not.
    async fn drawn(&mut self, why: Draw, drawn: Result<Option<Drawn>, RexError>) {
        let drawn = match drawn {
            Ok(Some(drawn)) => drawn,
            Ok(None) => return,
            Err(error) => {
                match why {
                    Draw::First => {
                        if let Some(first) = self.first.take() {
                            let _ = first.send(Err(error));
                        }
                    }
                    Draw::Restart => self.restart_failed(error),
                    Draw::Again => {
                        self.drawing = false;
                        let held = std::mem::take(&mut self.held);
                        emit(&self.shared, held).await;
                        if !error.is_connection() {
                            self.shared.fail(describe_failure(error));
                        }
                    }
                }
                return;
            }
        };
        // The rendering names the alternate screen among its modes when a full-screen program has it.
        self.behind_alternate = ENTERS_ALTERNATE_SCREEN.is_match(&drawn.screen);
        self.carry.clear();
        // What was held splits at the reading: the part before it is on the screen already.
        let held = std::mem::take(&mut self.held);
        let consumed = self
            .seen
            .load(Ordering::SeqCst)
            .saturating_sub(held.len() as u64);
        let from = (drawn.cut.saturating_sub(consumed) as usize).min(held.len());
        let after = held[from..].to_vec();
        self.drawing = false;
        emit(
            &self.shared,
            format!("{RESET}{}{}", drawn.screen, drawn.reports).into_bytes(),
        )
        .await;
        // The attach waits for the first screen, whichever reading drew it: the stream may
        // have broken and been opened again before the first one came back.
        if let Some(first) = self.first.take() {
            let _ = first.send(Ok(()));
        }
        if !after.is_empty() {
            let watch = self.behind_alternate.then(|| after.clone());
            emit(&self.shared, after).await;
            if let Some(after) = watch {
                self.watch_alternate_screen(&after);
            }
        }
    }

    /// A screen read while a full-screen program had it holds only that program's screen.
    /// When the program leaves, the shell's screen and scrollback behind it are drawn, which
    /// the window never saw.
    fn watch_alternate_screen(&mut self, data: &[u8]) {
        let mut text = std::mem::take(&mut self.carry);
        text.extend_from_slice(data);
        let left = LEAVES_ALTERNATE_SCREEN.is_match(&text);
        if !left {
            let keep = text.len().saturating_sub(SEQUENCE_CARRY);
            self.carry = text.split_off(keep);
            return;
        }
        self.behind_alternate = false;
        if self.drawing || self.shared.closed() {
            return;
        }
        self.start_draw(Draw::Again);
    }

    /// The output stream ended while the control connection still stands.
    fn stream_closed(&mut self, code: u16, reason: &str) {
        self.stream = None;
        if self.shared.closed() {
            return;
        }
        if code == DATA_CLOSE_BLOCK_CLOSED {
            // The stream is in order: a program that ended has said so before this.
            if self.tidy.is_none() {
                self.shared
                    .finish(Some(self.exit.clone().unwrap_or_else(TerminalEnding::gone)));
            }
            return;
        }
        if code == 1000 {
            self.shared.finish(Some(TerminalEnding::completed(None)));
            return;
        }
        // Anything else is the link, not the terminal: open the stream again and draw the screen anew.
        if self.shared.control.closed() || self.restarts >= 3 {
            self.shared
                .finish(Some(TerminalEnding::disconnected(format!(
                    "The terminal stream from the Rex server closed ({}).",
                    if reason.is_empty() {
                        code.to_string()
                    } else {
                        reason.to_string()
                    }
                ))));
            return;
        }
        self.restarts += 1;
        self.drawing = true;
        self.draw = None;
        self.held.clear();
        self.reopen = Some(Box::pin(open_stream(
            self.shared.clone(),
            self.dial.clone(),
            self.seen.clone(),
        )));
    }

    fn restart_failed(&mut self, error: RexError) {
        if error.is(&["not_found", "session_not_found"]) {
            self.shared.finish(Some(TerminalEnding::gone()));
        } else {
            self.shared.finish(Some(TerminalEnding::disconnected(
                describe_failure(error).message,
            )));
        }
    }

    // --- What the server says meanwhile --------------------------------------

    fn session_event(&mut self, event: RexSessionEvent) {
        let payload = &event.payload;
        match event.event_type.as_str() {
            "block_closed" => {
                let block = payload.get("block_id").and_then(Value::as_str);
                if block == Some(self.shared.block_id.as_str()) {
                    self.block_closed();
                    return;
                }
                if let Some(block) = block {
                    self.shown.remove(block);
                }
                self.changed();
            }
            "session_label_changed" => {
                if let Some(label) = payload
                    .get("label")
                    .and_then(Value::as_str)
                    .filter(|label| !label.is_empty())
                {
                    let renamed = {
                        let mut name = lock(&self.shared.name);
                        let renamed = name.as_deref() != Some(label);
                        if renamed {
                            *name = Some(label.to_string());
                        }
                        renamed
                    };
                    if renamed {
                        self.shared.notify(RexTerminalNotice::Renamed {
                            name: label.to_string(),
                        });
                    }
                }
                self.changed();
            }
            "session_view_changed"
            | "window_label_changed"
            | "window_created"
            | "window_closed"
            | "block_created"
            | "active_window_changed" => self.changed(),
            "block_event" => self.block_event(payload),
            _ => {}
        }
    }

    /// The server took the terminal out of its session. When that is because its program
    /// ended, how it ended is what the tab says, and that comes over the stream: a
    /// connection of its own, so either may be first. The stream gets a moment to say it,
    /// and ends the wait itself when it closes.
    fn block_closed(&mut self) {
        if self.tidy.is_some() {
            return;
        }
        if self.exit.is_some() || self.stream.is_none() {
            self.shared
                .finish(Some(self.exit.clone().unwrap_or_else(TerminalEnding::gone)));
            return;
        }
        self.gone_timer.get_or_insert(Instant::now() + EXIT_WORD);
    }

    /// An event of one of the session's terminals: news when it changes what a list says of the terminal.
    fn block_event(&mut self, payload: &Map<String, Value>) {
        let (Some(block_id), Some(name)) = (
            payload.get("block_id").and_then(Value::as_str),
            payload.get("name").and_then(Value::as_str),
        ) else {
            return;
        };
        let empty = Map::new();
        let fields = payload
            .get("payload")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let known = self.shown.entry(block_id.to_string()).or_default();
        if name == "program_status_removed" {
            known.retain(|key, _| !key.starts_with(STATUS_KEY));
            self.changed();
            return;
        }
        // A report is filed under its id, the rest under the event that said it.
        let status = name == "program_status_changed";
        let key = if status {
            format!(
                "{STATUS_KEY}{}",
                fields.get("id").and_then(Value::as_str).unwrap_or_default()
            )
        } else {
            name.to_string()
        };
        let shown = if status {
            Some(status_shown(fields.get("record")))
        } else {
            shown_of(name, fields)
        };
        let Some(shown) = shown else {
            return;
        };
        // A shell sets its title before every prompt, mostly to what it was, and a program
        // that counts its progress up reports many times a second.
        if known.get(&key) == Some(&shown) {
            return;
        }
        known.insert(key, shown);
        self.changed();
    }

    /// Say that something changed: at once, and once more for whatever follows within a moment.
    fn changed(&mut self) {
        if self.shared.closed() {
            return;
        }
        if self.change_timer.is_some() {
            self.change_waiting = true;
            return;
        }
        self.shared.notify(RexTerminalNotice::Changed);
        self.change_timer = Some(Instant::now() + CHANGE_GAP);
    }
}

/// A request the server passed on. Opening a link is the one a window can do.
fn asked(shared: &Shared, request: &RexClientRequest) -> bool {
    if request.kind != RexClientRequestKind::Perform
        || request.action.as_deref() != Some(REX_OPEN_URL_ACTION)
    {
        return false;
    }
    if shared.closed()
        || !shared.listening.load(Ordering::SeqCst)
        || shared.notices.receiver_count() == 0
    {
        return false;
    }
    let url = request
        .args
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty() && js::utf16_len(url) <= MAX_OPEN_URL_CHARS);
    let Some(url) = url else {
        shared.control.reply(
            &request.call_id,
            RexClientReply::Error {
                code: "refused".into(),
                message: "Muxus was asked to open a link it cannot read.".into(),
            },
        );
        return true;
    };
    {
        let now = Instant::now();
        let mut opening = lock(&shared.opening);
        opening.retain(|_, until| *until > now);
        opening.insert(request.call_id.clone(), now + OPEN_ANSWER);
    }
    shared.notify(RexTerminalNotice::Open {
        id: request.call_id.clone(),
        url: url.to_string(),
    });
    true
}

async fn input_loop(shared: Arc<Shared>, input: async_channel::Receiver<TransportInput>) {
    let mut decoder = Utf8Decoder::default();
    let mut waiting: VecDeque<TransportInput> = VecDeque::new();
    loop {
        let message = match waiting.pop_front() {
            Some(message) => message,
            None => match input.recv().await {
                Ok(message) => message,
                Err(_) => break,
            },
        };
        match message {
            TransportInput::Data(data) => {
                // What was typed while the last request was under way goes out as one.
                let mut text = decoder.write(&data);
                let mut messages = 1;
                while let Ok(next) = input.try_recv() {
                    match next {
                        TransportInput::Data(more) => {
                            text.push_str(&decoder.write(&more));
                            messages += 1;
                        }
                        other => {
                            waiting.push_back(other);
                            break;
                        }
                    }
                }
                shared.send_input(&text).await;
                for _ in 0..messages {
                    shared.feedback.input_written();
                }
            }
            TransportInput::Resize(size) => {
                lock(&shared.size).wanted = (size.cols as u32, size.rows as u32);
                let shared = shared.clone();
                tokio::spawn(async move {
                    let _ = shared.claim_size().await;
                });
            }
            TransportInput::Break { .. } => shared.feedback.break_sent(BreakOutcome::Declined(
                "BREAK is not available in a Rex terminal.".into(),
            )),
            TransportInput::Close => break,
        }
        if shared.closed() {
            return;
        }
    }
    // The window let the terminal go; its program runs on.
    shared.finish(None);
}

/// A terminal of a Rex session a window is attached to. Dropping it detaches: the program
/// keeps running on the server.
pub struct RexTerminal {
    shared: Arc<Shared>,
    channels: TransportChannels,
    notices: Mutex<Option<async_channel::Receiver<RexTerminalNotice>>>,
}

impl std::fmt::Debug for RexTerminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RexTerminal")
            .field("session_id", &self.shared.session_id)
            .field("block_id", &self.shared.block_id)
            .finish_non_exhaustive()
    }
}

impl RexTerminal {
    /// Attach to a terminal of a session and draw its screen.
    pub async fn attach(options: RexTerminalOptions) -> Result<RexTerminal, RexAttachError> {
        let control = RexControl::open(&options.dial, &options.client)
            .await
            .map_err(describe_failure)?;
        let found = {
            let _alone = match &options.exclusive {
                Some(exclusive) => Some(exclusive.lock().await),
                None => None,
            };
            find_terminal(&control, &options).await
        };
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                control.close();
                return Err(match error {
                    RexAttachError::Failed(error) => describe_failure(error).into(),
                    gone => gone,
                });
            }
        };
        let (channels, ends) = TransportChannels::pair(CHANNEL_CAPACITY);
        ends.feedback.track_written_input();
        ends.feedback.report_breaks();
        let (notices_tx, notices_rx) = async_channel::unbounded();
        let (inbox_tx, inbox_rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            control: control.clone(),
            session_id: found.session_id,
            block_id: found.block_id,
            name: Mutex::new(found.session_name),
            closed: AtomicBool::new(false),
            ending: Mutex::new(None),
            events: ends.events,
            notices: notices_tx,
            listening: AtomicBool::new(false),
            feedback: ends.feedback,
            size: Mutex::new(SizeState {
                wanted: (options.cols, options.rows),
                ..SizeState::default()
            }),
            size_done: Notify::new(),
            colors: Mutex::new(ColorState::default()),
            opening: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            runtime: tokio::runtime::Handle::current(),
        });
        drop(control);
        {
            let inbox = inbox_tx.clone();
            shared.control.on_close(move |reason| {
                let _ = inbox.send(Inbox::ControlClosed(reason.to_string()));
            });
            let inbox = inbox_tx;
            let session_id = shared.session_id.clone();
            shared.control.on_event(move |event| {
                if event.session_id == session_id {
                    let _ = inbox.send(Inbox::Event(event.clone()));
                }
            });
            let weak: Weak<Shared> = Arc::downgrade(&shared);
            shared.control.on_client_request(move |request| {
                weak.upgrade().is_some_and(|shared| asked(&shared, request))
            });
        }
        let failed = |shared: &Shared, error: RexError| {
            shared.finish(None);
            RexAttachError::from(describe_failure(error))
        };
        if let Err(error) = shared.claim_size().await {
            return Err(failed(&shared, error));
        }
        let seen = Arc::new(AtomicU64::new(0));
        let stream = match open_stream(shared.clone(), options.dial.clone(), seen.clone()).await {
            Ok(stream) => stream,
            Err(error) => return Err(failed(&shared, error)),
        };
        let (first_tx, first_rx) = oneshot::channel();
        let mut actor = Actor {
            shared: shared.clone(),
            dial: options.dial.clone(),
            inbox: inbox_rx,
            stream: Some(stream),
            exit: None,
            drawing: true,
            held: Vec::new(),
            seen,
            behind_alternate: false,
            carry: Vec::new(),
            restarts: 0,
            shown: HashMap::new(),
            change_timer: None,
            change_waiting: false,
            gone_timer: None,
            draw: None,
            reopen: None,
            tidy: None,
            first: Some(first_tx),
        };
        actor.start_draw(Draw::First);
        let running = tokio::spawn(actor.run());
        lock(&shared.tasks).push(running.abort_handle());
        match first_rx.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(failed(&shared, error)),
            Err(_) => {
                // The terminal ended before its screen was drawn.
                let said = lock(&shared.ending)
                    .as_ref()
                    .and_then(|ending| ending.message.clone());
                shared.finish(None);
                return Err(RexError::connection(
                    said.unwrap_or_else(|| "The connection to the Rex server closed.".into()),
                )
                .into());
            }
        }
        let typing = tokio::spawn(input_loop(shared.clone(), ends.input));
        lock(&shared.tasks).push(typing.abort_handle());
        if shared.closed() {
            typing.abort();
        }
        Ok(RexTerminal {
            shared,
            channels,
            notices: Mutex::new(Some(notices_rx)),
        })
    }

    pub fn session_id(&self) -> &str {
        &self.shared.session_id
    }

    pub fn block_id(&self) -> &str {
        &self.shared.block_id
    }

    /// What the session is called, for a tab that has to ask for it by name later.
    pub fn session_name(&self) -> Option<String> {
        lock(&self.shared.name).clone()
    }

    /// The byte stream of the terminal. Its events end when the terminal does;
    /// [`RexTerminal::ending`] then says how.
    pub fn channels(&self) -> TransportChannels {
        self.channels.clone()
    }

    /// Hear what the server says of the session while this window is attached. There is one
    /// listener: the notices are handed out once.
    pub fn take_notices(&self) -> Option<async_channel::Receiver<RexTerminalNotice>> {
        let notices = lock(&self.notices).take();
        if notices.is_some() {
            self.shared.listening.store(true, Ordering::SeqCst);
        }
        notices
    }

    pub fn closed(&self) -> bool {
        self.shared.closed()
    }

    /// Why the terminal closed, asked once it has. `None`: the window let it go.
    pub fn ending(&self) -> Option<TerminalEnding> {
        lock(&self.shared.ending).clone()
    }

    /// Tell the program that asked for a link what became of it: `Ok` when it was opened or
    /// put before the person, else why not.
    pub fn answer_open(&self, id: &str, outcome: Result<(), Option<String>>) {
        let Some(until) = lock(&self.shared.opening).remove(id) else {
            return;
        };
        if until <= Instant::now() {
            return;
        }
        self.shared.control.reply(
            id,
            match outcome {
                Ok(()) => RexClientReply::Result(Value::Null),
                Err(message) => RexClientReply::Error {
                    code: "refused".into(),
                    message: message
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| "Muxus did not open the link.".into()),
                },
            },
        );
    }

    /// Tell the server the colors this window draws in. The server answers a program that
    /// asks for the foreground or background color, and without these it has no answer to
    /// give. Like the size they are the owner's, so they take effect while this window holds
    /// the terminal.
    pub fn set_colors(&self, colors: RexColors) {
        if self.shared.closed() {
            return;
        }
        {
            let mut state = lock(&self.shared.colors);
            state.next = Some(colors);
            if std::mem::replace(&mut state.coloring, true) {
                return;
            }
        }
        let shared = self.shared.clone();
        self.shared.runtime.spawn(async move {
            loop {
                let next = {
                    let mut state = lock(&shared.colors);
                    match state.next.take().filter(|_| !shared.closed()) {
                        Some(next) => next,
                        None => {
                            state.coloring = false;
                            return;
                        }
                    }
                };
                let palette: Vec<String> = next
                    .palette
                    .iter()
                    .map(|(index, color)| format!("{index}={color}"))
                    .collect();
                let sent = shared
                    .control
                    .terminal(
                        &shared.session_id,
                        &shared.block_id,
                        "set_theme",
                        json!({
                            "foreground": next.foreground.unwrap_or_default(),
                            "background": next.background.unwrap_or_default(),
                            "cursor": next.cursor.unwrap_or_default(),
                            "palette": palette,
                        }),
                    )
                    .await;
                // Colors are a courtesy to the programs inside; the terminal works without them.
                if sent.is_err() {
                    lock(&shared.colors).coloring = false;
                    return;
                }
            }
        });
    }

    /// Detach the tab while the program keeps running on the server.
    pub fn close(&self) {
        self.shared.finish(None);
    }

    /// The way to the server is gone.
    pub fn lost(&self, message: impl Into<String>) {
        self.shared
            .finish(Some(TerminalEnding::disconnected(message)));
    }
}

impl Drop for RexTerminal {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_cut_between_characters() {
        let text = format!("{}\u{1F600}b", "a".repeat(INPUT_CHUNK_CHARS - 1));
        let chunks = input_chunks(&text);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), INPUT_CHUNK_CHARS - 1);
        assert_eq!(chunks[1], "\u{1F600}b");
        assert!(input_chunks("").is_empty());
        assert_eq!(input_chunks("abc"), vec!["abc"]);
    }

    #[test]
    fn a_character_cut_by_the_end_of_a_chunk_waits_for_its_rest() {
        let mut decoder = Utf8Decoder::default();
        let bytes = "é€".as_bytes();
        assert_eq!(decoder.write(&bytes[..1]), "");
        assert_eq!(decoder.write(&bytes[1..3]), "é");
        assert_eq!(decoder.write(&bytes[3..]), "€");
        assert_eq!(decoder.write(&[0xff, b'a']), "\u{fffd}a");
    }
}
