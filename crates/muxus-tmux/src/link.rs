//! One control client attached to one tmux session, and the panes tabs show through it
//! (port of `server/src/tmux/link.ts`).
//!
//! The TypeScript runs on one thread, where what a client tells and what a tab asks never
//! meet halfway. Here one lock stands for that thread: everything a link knows is behind
//! it, the client's reader tells under it, and what must not run under it (closing the
//! client, telling those who wait for the link to close) is put aside until it is let go.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use muxus_core::js;
use tokio::runtime::Handle;
use tokio::sync::{Notify, oneshot, watch};

use crate::control::{
    BoxFuture, OpenFailure, TmuxControl, TmuxControlHandlers, TmuxError, TmuxErrorCode, TmuxOpen,
    tmux_command,
};
use crate::layout::{Cells, TmuxLayout, fit_layout, layout_panes, parse_tmux_layout};
use crate::listing::{TmuxVersion, tmux_at_least};
use crate::screen::{capture_commands, draw_pane, pane_state_command, parse_pane_state};
use crate::window_name::WindowNameFilter;

/// What a tmux server says of a session a tab is attached to, as it happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxTerminalNotice {
    /// The session has another name now.
    Renamed { name: String },
    /// Something a list of the session shows changed: worth reading the host again.
    Changed,
    /// The size tmux gives the pane, which may not be the one the window asked for.
    Size { cols: u32, rows: u32 },
    /// The folder the pane's program is in. tmux knows it, whether or not the shell
    /// reports one.
    Folder { path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmuxGoneWhat {
    Session,
    Terminal,
}

/// What a tab was attached to is no longer on the server, and the tab came back without
/// anybody asking, so nothing is started in its place. This is how the tab's session ends,
/// not a failure of the connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TmuxGone {
    pub what: TmuxGoneWhat,
    pub message: String,
}

impl TmuxGone {
    pub fn new(what: TmuxGoneWhat, session_name: Option<&str>) -> Self {
        let message = match what {
            TmuxGoneWhat::Session => format!(
                "The tmux session{} has ended. Reconnecting starts it again.",
                match session_name {
                    Some(name) if !name.is_empty() => format!(" {name}"),
                    _ => String::new(),
                }
            ),
            TmuxGoneWhat::Terminal => {
                "This terminal was closed on the tmux server. Reconnecting opens a new one."
                    .to_owned()
            }
        };
        Self { what, message }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndingReason {
    Completed,
    Failed,
    Disconnected,
}

/// How a pane's tab ended, where the link knows more than that it closed
/// (`TerminalEnding` of `server/src/transports/terminal-transport.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalEnding {
    pub reason: EndingReason,
    /// The exit status of the program the session ran.
    pub code: Option<i32>,
    pub message: Option<String>,
}

impl TerminalEnding {
    pub fn completed() -> Self {
        Self {
            reason: EndingReason::Completed,
            code: None,
            message: None,
        }
    }

    fn of(reason: EndingReason, message: impl Into<String>) -> Self {
        Self {
            reason,
            code: None,
            message: Some(message.into()),
        }
    }
}

/// Bytes of input one command carries, each as two hex digits.
const INPUT_CHUNK_BYTES: usize = 256;
/// Sizes asked for within this long are given to tmux as one request.
const SIZE_SETTLE: Duration = Duration::from_millis(15);
/// News of a session is passed on at most this often.
const NEWS: Duration = Duration::from_millis(300);
/// How often a screen is read again when a program changed screens while it was read.
const DRAW_TRIES: usize = 3;

/// What is watched of every pane, so a list hears of a new title or program without asking.
const WATCHED: &str = "#{pane_title}|#{pane_current_command}|#{pane_current_path}";
const SUBSCRIPTION: &str = "muxus";
/// Watched once more on its own, for the tab that shows the pane: what tmux then tells is
/// the folder and nothing else, with no title beside it that may hold the sign the parts
/// are divided by.
const FOLDER: &str = "#{pane_current_path}";
const FOLDER_SUBSCRIPTION: &str = "muxus-folder";
/// A folder's name is no longer than this to the window that follows it.
const MAX_FOLDER_CHARS: usize = 4096;

const LIST_FORMAT: &str = "#{window_id}\t#{pane_id}\t#{pane_dead}\t#{window_layout}";

const SESSION_ENDED: &str = "The tmux session has ended.";

/// `name $session @window index %pane : value`: how tmux tells of a pane whose watched
/// value changed. The name, the pane and the value.
fn pane_value(rest: &str) -> Option<(&str, &str, &str)> {
    fn numbered<'a>(text: &'a str, sigil: &str) -> Option<(&'a str, &'a str)> {
        let digits = text.strip_prefix(sigil)?;
        let end = digits
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(digits.len());
        if end == 0 {
            return None;
        }
        let length = sigil.len() + end;
        Some((&text[..length], &text[length..]))
    }
    let space = rest.find(' ')?;
    let name = &rest[..space];
    if name.is_empty() || name.chars().any(js::is_js_whitespace) {
        return None;
    }
    let (_, after) = numbered(&rest[space + 1..], "$")?;
    let (_, after) = numbered(after.strip_prefix(' ')?, "@")?;
    let (_, after) = numbered(after.strip_prefix(' ')?, "")?;
    let (pane, after) = numbered(after.strip_prefix(' ')?, "%")?;
    let value = after.strip_prefix(" : ")?;
    (!value.contains(['\n', '\r', '\u{2028}', '\u{2029}'])).then_some((name, pane, value))
}

/// Whether the session still runs.
pub type Alive = Arc<dyn Fn() -> BoxFuture<Result<bool, String>> + Send + Sync>;

#[derive(Clone)]
pub struct TmuxLinkOptions {
    pub open: TmuxOpen,
    /// The session, by tmux's own id for it, such as `$3`.
    pub session: String,
    pub version: Option<TmuxVersion>,
    /// Whether the session still runs, asked when the client was ended and tmux did not say
    /// why: a session that ended and a client another one detached look the same from here.
    pub alive: Option<Alive>,
}

/// What is done once the lock is let go.
enum Effect {
    CloseControl,
    Closed(Vec<Box<dyn FnOnce() + Send>>),
}

struct LinkState {
    /// The tabs of each pane, panes and tabs in the order they attached.
    panes: Vec<(String, Vec<Arc<TerminalInner>>)>,
    /// What takes the window names out of each pane's output, which no tab can read.
    names: HashMap<String, WindowNameFilter>,
    /// The size each pane was last asked to have, by the tab resized last.
    wanted: HashMap<String, Cells>,
    /// The windows in the order tmux lists them.
    layouts: Vec<(String, TmuxLayout)>,
    known: BTreeSet<String>,
    /// What was last asked of tmux for a window, so the same is not asked twice.
    asked: HashMap<String, String>,
    asked_whole: Option<String>,
    holds: u32,
    ended: bool,
    detaching: bool,
    /// Counts up whenever the sizes that wait to be asked for are asked for or dropped.
    size_timer: u64,
    syncing: bool,
    sync_again: bool,
    sync_result: Result<(), TmuxError>,
    /// Counts up whenever news that waits to be told is told or dropped.
    news_timer: u64,
    news_waiting: bool,
    inputs: u32,
    drained: Vec<oneshot::Sender<()>>,
    close_listeners: Vec<Box<dyn FnOnce() + Send>>,
    name: String,
    effects: Vec<Effect>,
}

struct LinkInner {
    control: TmuxControl,
    options: TmuxLinkOptions,
    runtime: Handle,
    state: Mutex<LinkState>,
    /// One request for sizes at a time, in the order they were made.
    sizing: tokio::sync::Mutex<()>,
    /// Counts the readings of the session that have finished.
    synced: watch::Sender<u64>,
}

impl Drop for LinkInner {
    fn drop(&mut self) {
        // Nothing holds the link any more: its client has nobody to read it.
        self.control.close();
    }
}

struct LinkHandlers(Weak<LinkInner>);

impl TmuxControlHandlers for LinkHandlers {
    fn output(&self, pane: &str, data: Vec<u8>) {
        if let Some(link) = self.0.upgrade() {
            link.output(pane, &data);
        }
    }

    fn notification(&self, name: &str, rest: &str) {
        if let Some(link) = self.0.upgrade() {
            link.notification(name, rest);
        }
    }

    fn closed(&self, exited: bool, reason: Option<&str>) {
        if let Some(link) = self.0.upgrade() {
            link.with(|state| link.client_closed(state, exited, reason));
        }
    }
}

/// One control client attached to one tmux session, shared by every tab that shows a pane
/// of it: tmux sends such a client what all panes of its session print, and takes commands
/// for any of them.
#[derive(Clone)]
pub struct TmuxLink {
    inner: Arc<LinkInner>,
}

impl TmuxLink {
    /// Attach a control client to a session. Fails as `NotFound` when the session is not
    /// there.
    pub async fn open(options: TmuxLinkOptions) -> Result<TmuxLink, TmuxError> {
        let argv = ["tmux", "-u", "-C", "attach-session", "-t", &options.session]
            .map(str::to_owned)
            .to_vec();
        let stream = (options.open)(argv).await.map_err(describe_open_failure)?;
        let runtime = Handle::current();
        let inner = Arc::new_cyclic(|link: &Weak<LinkInner>| LinkInner {
            control: TmuxControl::on(&runtime, stream, Arc::new(LinkHandlers(link.clone()))),
            options,
            runtime: runtime.clone(),
            state: Mutex::new(LinkState {
                panes: Vec::new(),
                names: HashMap::new(),
                wanted: HashMap::new(),
                layouts: Vec::new(),
                known: BTreeSet::new(),
                asked: HashMap::new(),
                asked_whole: None,
                holds: 0,
                ended: false,
                detaching: false,
                size_timer: 0,
                syncing: false,
                sync_again: false,
                sync_result: Ok(()),
                news_timer: 0,
                news_waiting: false,
                inputs: 0,
                drained: Vec::new(),
                close_listeners: Vec::new(),
                name: String::new(),
                effects: Vec::new(),
            }),
            sizing: tokio::sync::Mutex::new(()),
            synced: watch::Sender::new(0),
        });
        let link = TmuxLink { inner };
        let started = async {
            link.inner.control.ready().await?;
            link.inner.start().await
        };
        if let Err(error) = started.await {
            link.inner.with(|state| state.detaching = true);
            link.inner.control.close();
            return Err(error);
        }
        Ok(link)
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().ended
    }

    /// The session's name, as tmux last told it.
    pub fn name(&self) -> String {
        self.inner.lock().name.clone()
    }

    /// Keep the link open while something is about to use it.
    pub fn hold(&self) {
        self.inner.lock().holds += 1;
    }

    pub fn release(&self) {
        self.inner.with(|state| {
            state.holds = state.holds.saturating_sub(1);
            self.inner.close_if_unused(state);
        });
    }

    /// Told once when the link has closed; at once when it already has.
    pub fn on_close(&self, listener: impl FnOnce() + Send + 'static) {
        self.inner.with(|state| {
            if state.ended {
                state.effects.push(Effect::Closed(vec![Box::new(listener)]));
            } else {
                state.close_listeners.push(Box::new(listener));
            }
        });
    }

    /// Every pane of every session of the server, in the given format. A client that is
    /// attached anyway asks without a command having to be started.
    pub async fn list(&self, format: &str) -> Result<Vec<String>, TmuxError> {
        let line = tmux_command(&["list-panes", "-a", "-F", format])?;
        self.inner.control.command(line).await
    }

    /// Attach to a pane: give it the window's size, as far as tmux lets this client decide
    /// it, and draw its screen. Everything the pane prints from then on follows.
    ///
    /// `pane` is tmux's own id; `session` and `block` are the ids Muxus knows them by.
    pub async fn attach_pane(
        &self,
        pane: &str,
        session: &str,
        block: &str,
        cols: u32,
        rows: u32,
    ) -> Result<TmuxTerminal, TmuxError> {
        let link = &self.inner;
        // A pane made a moment ago: tmux tells its clients of a new window after it has
        // answered the command that made it, and a host that answers quickly is back before
        // the client has read of it. The session is read rather than the pane refused.
        // (The TypeScript refuses it; there the answer takes longer than the news.)
        let unheard = {
            let state = link.lock();
            !state.ended && !state.known.contains(pane)
        };
        if unheard {
            link.sync(false).await?;
        }
        let terminal = link.with(|state| {
            if state.ended {
                return Err(TmuxError::new(
                    "The tmux client is not connected.",
                    TmuxErrorCode::Connection,
                ));
            }
            if !state.known.contains(pane) {
                return Err(TmuxError::new(
                    format!("can't find pane: {pane}"),
                    TmuxErrorCode::NotFound,
                ));
            }
            let folder = tmux_command(&["display-message", "-p", "-t", pane, FOLDER])?;
            let terminal = Arc::new(TerminalInner {
                link: Arc::clone(link),
                pane: pane.to_owned(),
                session_id: session.to_owned(),
                block_id: block.to_owned(),
                state: Mutex::new(TerminalState {
                    session_name: (!state.name.is_empty()).then(|| state.name.clone()),
                    live: false,
                    paused: false,
                    closed: false,
                    end: None,
                    size: None,
                    path: None,
                    queue: VecDeque::new(),
                    listening: false,
                }),
                wake: Notify::new(),
            });
            match state.panes.iter_mut().find(|(known, _)| known == pane) {
                Some((_, attached)) => attached.push(Arc::clone(&terminal)),
                None => state
                    .panes
                    .push((pane.to_owned(), vec![Arc::clone(&terminal)])),
            }
            // Where the pane is now: tmux tells of a folder only when it changes. Read as
            // the answer arrives, so that a change told right after it comes after it.
            let told = Arc::clone(&terminal);
            drop(link.control.commands(
                vec![folder],
                Some(Box::new(move |blocks| {
                    told.folder(
                        blocks
                            .first()
                            .and_then(|block| block.first())
                            .map_or("", String::as_str),
                    );
                })),
            ));
            state.wanted.insert(pane.to_owned(), Cells { cols, rows });
            Ok(terminal)
        })?;
        // From here on the tab's own handle lets go of the pane when it is dropped, which is
        // also what happens when attaching fails or is given up halfway.
        let terminal = TmuxTerminal { inner: terminal };
        link.apply_sizes().await?;
        link.draw(&terminal.inner).await?;
        Ok(terminal)
    }

    /// The connection underneath is gone, for a reason the caller knows better.
    pub fn lost(&self, message: &str) {
        self.inner.with(|state| {
            self.inner.end(
                state,
                Some(TerminalEnding::of(EndingReason::Disconnected, message)),
            );
        });
    }
}

impl LinkInner {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Work on what the link knows, then do what that work put aside.
    fn with<R>(&self, work: impl FnOnce(&mut LinkState) -> R) -> R {
        let (result, effects) = {
            let mut state = self.lock();
            let result = work(&mut state);
            (result, std::mem::take(&mut state.effects))
        };
        for effect in effects {
            match effect {
                Effect::CloseControl => self.control.close(),
                Effect::Closed(listeners) => {
                    for listener in listeners {
                        listener();
                    }
                }
            }
        }
        result
    }

    async fn start(self: &Arc<Self>) -> Result<(), TmuxError> {
        let name = tmux_command(&["display-message", "-p", "#{session_name}"])?;
        let blocks = self.control.commands(vec![name], None).await?;
        let name = blocks
            .first()
            .and_then(|block| block.first())
            .cloned()
            .unwrap_or_default();
        self.with(|state| state.name = name);
        self.sync(false).await?;
        // Not every tmux Muxus attaches to has it, and the lists are read every few seconds
        // anyway.
        for subscription in [
            format!("{SUBSCRIPTION}:%*:{WATCHED}"),
            format!("{FOLDER_SUBSCRIPTION}:%*:{FOLDER}"),
        ] {
            let line = tmux_command(&["refresh-client", "-B", &subscription])?;
            drop(self.control.command(line));
        }
        Ok(())
    }

    // --- Panes ---------------------------------------------------------------

    /// Read a pane's screen and hand it to a tab. Which commands read it depends on whether
    /// a full-screen program has the screen, so that is asked first; the reading itself is
    /// one line, state and screen together, and what the pane prints after it is what the
    /// tab gets next.
    async fn draw(self: &Arc<Self>, terminal: &Arc<TerminalInner>) -> Result<(), TmuxError> {
        let pane = terminal.pane.clone();
        for _ in 0..DRAW_TRIES {
            let described = self.control.command(pane_state_command(&pane)?).await?;
            let before = parse_pane_state(&described).ok_or_else(|| {
                TmuxError::new("tmux did not describe the pane.", TmuxErrorCode::Command)
            })?;
            let drawn = Arc::new(AtomicBool::new(false));
            let mut lines = vec![pane_state_command(&pane)?];
            lines.extend(capture_commands(&pane, &before)?);
            let (link, tab, done) = (
                Arc::downgrade(self),
                Arc::clone(terminal),
                Arc::clone(&drawn),
            );
            self.control
                .commands(
                    lines,
                    Some(Box::new(move |blocks| {
                        let Some(state) = blocks.first().and_then(|block| parse_pane_state(block))
                        else {
                            return;
                        };
                        // The commands were chosen for the screen the pane showed a moment ago.
                        if (state.alternate_on != 0) != (before.alternate_on != 0) {
                            return;
                        }
                        if state.alternate_on != 0
                            && (state.history_size > 0) != (before.history_size > 0)
                        {
                            return;
                        }
                        let Some(link) = link.upgrade() else {
                            return;
                        };
                        link.with(|known| {
                            // What the pane prints next carries on from what tmux holds of
                            // an unfinished sequence.
                            let names = known.names.entry(tab.pane.clone()).or_default();
                            let screen = draw_pane(&state, &blocks[1..], |pending| {
                                names.resume(&pending).into_owned()
                            });
                            tab.drawn(screen, cell(state.pane_width), cell(state.pane_height));
                        });
                        done.store(true, Ordering::SeqCst);
                    })),
                )
                .await?;
            if drawn.load(Ordering::SeqCst) {
                return Ok(());
            }
        }
        Err(TmuxError::new(
            "The pane kept changing screens while it was read.",
            TmuxErrorCode::Command,
        ))
    }

    /// A tab lets go of its pane. The last one to leave detaches the client.
    fn detach(&self, state: &mut LinkState, terminal: &Arc<TerminalInner>) {
        let Some(index) = state
            .panes
            .iter()
            .position(|(pane, _)| *pane == terminal.pane)
        else {
            return;
        };
        let attached = &mut state.panes[index].1;
        let Some(at) = attached.iter().position(|tab| Arc::ptr_eq(tab, terminal)) else {
            return;
        };
        attached.remove(at);
        if attached.is_empty() {
            state.panes.remove(index);
            state.names.remove(&terminal.pane);
            state.wanted.remove(&terminal.pane);
        }
        self.close_if_unused(state);
    }

    fn close_if_unused(&self, state: &mut LinkState) {
        if state.ended || state.holds > 0 || !state.panes.is_empty() {
            return;
        }
        state.detaching = true;
        self.end(state, None);
    }

    /// A tab is over: for the tab, and for the link that showed it its pane.
    fn finish(
        &self,
        state: &mut LinkState,
        terminal: &Arc<TerminalInner>,
        end: Option<TerminalEnding>,
    ) {
        let Some(paused) = terminal.finished(end) else {
            return;
        };
        if paused {
            self.control.resume();
        }
        self.detach(state, terminal);
    }

    fn output(&self, pane: &str, data: &[u8]) {
        self.with(|state| {
            let LinkState { panes, names, .. } = state;
            let Some((_, attached)) = panes.iter().find(|(known, _)| known == pane) else {
                return;
            };
            let shown = names.entry(pane.to_owned()).or_default().push(data);
            if shown.is_empty() {
                return;
            }
            for terminal in attached {
                terminal.output(&shown);
            }
        });
    }

    // --- Input ---------------------------------------------------------------

    /// Type bytes into a pane, as they are.
    fn send(self: &Arc<Self>, pane: &str, data: &[u8]) {
        self.with(|state| {
            if state.ended {
                return;
            }
            for chunk in data.chunks(INPUT_CHUNK_BYTES) {
                let mut words = vec![
                    "send-keys".to_owned(),
                    "-H".into(),
                    "-t".into(),
                    pane.to_owned(),
                ];
                words.extend(chunk.iter().map(|byte| format!("{byte:02x}")));
                let Ok(line) = tmux_command(&words) else {
                    continue;
                };
                state.inputs += 1;
                let sent = self.control.command(line);
                let link = Arc::clone(self);
                self.runtime.spawn(async move {
                    let missing =
                        matches!(&sent.await, Err(error) if error.code == TmuxErrorCode::NotFound);
                    // The pane is gone: the tabs that show it are told once that is confirmed.
                    if missing {
                        link.schedule_sync();
                    }
                    let drained = {
                        let mut state = link.lock();
                        state.inputs = state.inputs.saturating_sub(1);
                        if state.inputs == 0 {
                            std::mem::take(&mut state.drained)
                        } else {
                            Vec::new()
                        }
                    };
                    for waiting in drained {
                        let _ = waiting.send(());
                    }
                });
            }
        });
    }

    async fn drain(&self) {
        let drained = {
            let mut state = self.lock();
            if state.ended || state.inputs == 0 {
                return;
            }
            let (done, drained) = oneshot::channel();
            state.drained.push(done);
            drained
        };
        let _ = drained.await;
    }

    /// Tell tmux the colors a pane is drawn in, for programs that ask their terminal for
    /// them. tmux takes such an answer from a control client since 3.5; an older one
    /// answers with what it has, which is nothing.
    fn colors(&self, pane: &str, foreground: Option<&str>, background: Option<&str>) {
        let Some(version) = self.options.version else {
            return;
        };
        if self.lock().ended || !tmux_at_least(Some(version), 3, 5) {
            return;
        }
        let report = |code: u32, color: Option<&str>| -> Option<String> {
            let hex = color?.strip_prefix('#')?;
            if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            let (red, green, blue) = (&hex[0..2], &hex[2..4], &hex[4..6]);
            // In double quotes tmux reads `\033` as the escape character and `\\` as a
            // backslash.
            Some(format!(
                r#"refresh-client -r "{pane}:\033]{code};rgb:{red}{red}/{green}{green}/{blue}{blue}\033\\""#
            ))
        };
        for line in [report(10, foreground), report(11, background)]
            .into_iter()
            .flatten()
        {
            drop(self.control.command(line));
        }
    }

    // --- Sizes ---------------------------------------------------------------

    /// A tab's pane was resized: its pane on the server should follow.
    fn want(self: &Arc<Self>, pane: &str, cols: u32, rows: u32) {
        let mut state = self.lock();
        if state.ended || !state.panes.iter().any(|(known, _)| known == pane) {
            return;
        }
        let wanted = Cells { cols, rows };
        if state.wanted.get(pane) == Some(&wanted) {
            return;
        }
        state.wanted.insert(pane.to_owned(), wanted);
        state.size_timer += 1;
        let timer = state.size_timer;
        let link = Arc::downgrade(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(SIZE_SETTLE).await;
            let Some(link) = link.upgrade() else {
                return;
            };
            if link.lock().size_timer != timer {
                return;
            }
            let _ = link.apply_sizes().await;
        });
    }

    /// Ask tmux for the sizes the tabs want. The panes of one window share its space: they
    /// are fitted together so that none is larger than its tab. And a window takes the size
    /// of the client that was typed into last, so with another client on the session tmux
    /// may not follow. What tmux then gives each pane is told to its tabs, which draw at
    /// that size.
    async fn apply_sizes(self: &Arc<Self>) -> Result<(), TmuxError> {
        // Sizes that waited to be asked for are asked for now.
        self.lock().size_timer += 1;
        let link = Arc::clone(self);
        // On a task of its own: what was worked out is asked of tmux and read back whether
        // or not whoever wanted it still waits.
        let run = self.runtime.spawn(async move {
            let _turn = link.sizing.lock().await;
            let lines = link.with(|state| link.sizes(state));
            // A command tmux refuses, such as a pane that is too small to shrink, leaves the
            // rest as it is.
            for line in lines {
                let _ = link.control.command(line).await;
            }
            link.sync(true).await
        });
        run.await.unwrap_or_else(|_| {
            Err(TmuxError::new(
                "The tmux client is not connected.",
                TmuxErrorCode::Connection,
            ))
        })
    }

    /// The commands that give the windows the sizes their tabs want.
    fn sizes(&self, state: &mut LinkState) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        let per_window = tmux_at_least(self.options.version, 3, 3);
        let mut windows: Vec<Cells> = Vec::new();
        for (window, layout) in &state.layouts {
            let all = layout_panes(Some(layout));
            let panes: Vec<_> = all
                .iter()
                .filter(|pane| state.wanted.contains_key(&pane.pane))
                .collect();
            if panes.is_empty() {
                continue;
            }
            let size = fit_layout(layout, &state.wanted);
            windows.push(Cells {
                cols: size.cols,
                rows: size.rows,
            });
            let resized = if all.len() > 1 { panes } else { Vec::new() };
            let fitted = |pane: &str| size.panes.get(pane).copied();
            let signature = format!(
                "{} {}",
                if per_window {
                    format!("{}x{}", size.cols, size.rows)
                } else {
                    String::new()
                },
                resized
                    .iter()
                    .filter_map(|pane| {
                        let fitted = fitted(&pane.pane)?;
                        Some(format!("{}={}x{}", pane.pane, fitted.cols, fitted.rows))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            );
            if state.asked.get(window) == Some(&signature) {
                continue;
            }
            state.asked.insert(window.clone(), signature);
            if per_window {
                lines.extend(tmux_command(&[
                    "refresh-client",
                    "-C",
                    &format!("{window}:{}x{}", size.cols, size.rows),
                ]));
            }
            // Panes that share a window: each is given its place in it, in reading order, so
            // that the border a pane moves is the one towards those still to come.
            for pane in resized {
                let Some(fitted) = fitted(&pane.pane) else {
                    continue;
                };
                if fitted.cols != pane.cols {
                    lines.extend(tmux_command(&[
                        "resize-pane",
                        "-t",
                        &pane.pane,
                        "-x",
                        &fitted.cols.to_string(),
                    ]));
                }
                if fitted.rows != pane.rows {
                    lines.extend(tmux_command(&[
                        "resize-pane",
                        "-t",
                        &pane.pane,
                        "-y",
                        &fitted.rows.to_string(),
                    ]));
                }
            }
        }
        if !per_window && !windows.is_empty() {
            // Before tmux 3.3 a client has one size for all its windows: the largest every
            // tab has room for.
            let cols = windows.iter().map(|size| size.cols).min().unwrap_or(0);
            let rows = windows.iter().map(|size| size.rows).min().unwrap_or(0);
            let whole = format!("{cols}x{rows}");
            if state.asked_whole.as_deref() != Some(&whole) {
                if let Ok(line) = tmux_command(&["refresh-client", "-C", &whole]) {
                    lines.insert(0, line);
                }
                state.asked_whole = Some(whole);
            }
        }
        lines
    }

    // --- Following the session -------------------------------------------------

    fn schedule_sync(self: &Arc<Self>) {
        let link = Arc::clone(self);
        self.runtime.spawn(async move {
            let _ = link.sync(false).await;
        });
    }

    /// Read which panes the session has and how its windows are divided. A tab whose pane
    /// is gone ends, and each tab hears the size of its pane, when it changed or when
    /// `tell` asks for it.
    async fn sync(self: &Arc<Self>, tell: bool) -> Result<(), TmuxError> {
        loop {
            let mut finished = self.synced.subscribe();
            let started = {
                let mut state = self.lock();
                if state.syncing {
                    state.sync_again = true;
                    false
                } else {
                    state.syncing = true;
                    // On a task of its own: a reading somebody gave up waiting for is still
                    // read to its end, for those who wait for it beside them.
                    self.runtime.spawn(Arc::clone(self).read_session(tell));
                    true
                }
            };
            let _ = finished.changed().await;
            let result = self.lock().sync_result.clone();
            if started || !tell {
                return result;
            }
            // The reading that was under way told nobody; one that does comes after it.
            result?;
        }
    }

    async fn read_session(self: Arc<Self>, tell: bool) {
        let result = async {
            let list = tmux_command(&["list-panes", "-s", "-F", LIST_FORMAT])?;
            loop {
                self.lock().sync_again = false;
                let lines = self.control.command(list.clone()).await?;
                let again = self.with(|state| {
                    self.read(state, &lines, tell);
                    state.sync_again && !state.ended
                });
                if !again {
                    return Ok(());
                }
            }
        }
        .await;
        {
            let mut state = self.lock();
            state.syncing = false;
            state.sync_result = result;
        }
        self.synced.send_modify(|count| *count += 1);
    }

    fn read(self: &Arc<Self>, state: &mut LinkState, lines: &[String], tell: bool) {
        let mut layouts: Vec<(String, TmuxLayout)> = Vec::new();
        let mut known = BTreeSet::new();
        for line in lines {
            let mut fields = line.split('\t');
            let (window, pane, dead, layout) = (
                fields.next().unwrap_or(""),
                fields.next().unwrap_or(""),
                fields.next().unwrap_or(""),
                fields.next().unwrap_or(""),
            );
            if window.is_empty() || pane.is_empty() || dead == "1" {
                continue;
            }
            known.insert(pane.to_owned());
            if !layouts.iter().any(|(listed, _)| listed == window)
                && let Some(parsed) = parse_tmux_layout(layout)
            {
                layouts.push((window.to_owned(), parsed));
            }
        }
        let changed = known != state.known;
        let mut sizes: HashMap<String, Cells> = HashMap::new();
        for (_, layout) in &layouts {
            for pane in layout_panes(Some(layout)) {
                sizes.insert(
                    pane.pane,
                    Cells {
                        cols: pane.cols,
                        rows: pane.rows,
                    },
                );
            }
        }
        state
            .asked
            .retain(|window, _| layouts.iter().any(|(listed, _)| listed == window));
        state.layouts = layouts;
        state.known = known;
        for (pane, attached) in state.panes.clone() {
            if !state.known.contains(&pane) {
                for terminal in &attached {
                    self.finish(state, terminal, Some(TerminalEnding::completed()));
                }
                continue;
            }
            if let Some(size) = sizes.get(&pane) {
                for terminal in &attached {
                    terminal.sized(size.cols, size.rows, tell);
                }
            }
        }
        if changed {
            self.news(state);
        }
    }

    fn notification(self: &Arc<Self>, name: &str, rest: &str) {
        match name {
            "session-renamed" => self.with(|state| {
                // `$3 name` from most versions, the name alone from some.
                let own = rest.split_once(' ').filter(|(session, _)| {
                    session.strip_prefix('$').is_some_and(|digits| {
                        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
                    })
                });
                if let Some((session, _)) = own
                    && session != self.options.session
                {
                    return;
                }
                let renamed = own.map_or(rest, |(_, renamed)| renamed);
                if renamed.is_empty() || renamed == state.name {
                    return;
                }
                state.name = renamed.to_owned();
                for terminal in terminals(state) {
                    terminal.renamed(renamed);
                }
            }),
            "session-changed" => {
                // The session ended and tmux moved this client to another one: not what the
                // tabs show.
                let session = rest.split(' ').next().unwrap_or("");
                if !session.is_empty() && session != self.options.session {
                    self.with(|state| {
                        self.end(
                            state,
                            Some(TerminalEnding::of(EndingReason::Completed, SESSION_ENDED)),
                        );
                    });
                }
            }
            "layout-change" | "window-add" | "window-close" | "unlinked-window-close" => {
                self.schedule_sync();
            }
            "subscription-changed" => self.with(|state| {
                if let Some((subscription, pane, value)) = pane_value(rest)
                    && subscription == FOLDER_SUBSCRIPTION
                {
                    // The lists hear of the folder through what is watched for them.
                    if let Some((_, attached)) = state.panes.iter().find(|(known, _)| known == pane)
                    {
                        for terminal in attached {
                            terminal.folder(value);
                        }
                    }
                    return;
                }
                self.news(state);
            }),
            "window-renamed" | "sessions-changed" => self.with(|state| self.news(state)),
            _ => {}
        }
    }

    /// Tell the tabs that the lists are worth reading again, once for a burst of changes.
    fn news(self: &Arc<Self>, state: &mut LinkState) {
        if state.news_waiting || state.ended {
            return;
        }
        state.news_waiting = true;
        state.news_timer += 1;
        let timer = state.news_timer;
        let link = Arc::downgrade(self);
        self.runtime.spawn(async move {
            tokio::time::sleep(NEWS).await;
            let Some(link) = link.upgrade() else {
                return;
            };
            let mut state = link.lock();
            if state.news_timer != timer || !state.news_waiting {
                return;
            }
            state.news_waiting = false;
            // One tab passes it on: the lists are read once however many tabs a session has.
            if let Some(first) = terminals(&state).first() {
                first.changed();
            }
        });
    }

    // --- Ending --------------------------------------------------------------

    fn client_closed(self: &Arc<Self>, state: &mut LinkState, exited: bool, reason: Option<&str>) {
        if state.ended {
            return;
        }
        if state.detaching || state.panes.is_empty() {
            self.end(state, None);
            return;
        }
        if !exited {
            self.end(
                state,
                Some(TerminalEnding::of(
                    EndingReason::Disconnected,
                    reason.unwrap_or("The connection to tmux closed."),
                )),
            );
            return;
        }
        if reason.is_some_and(|reason| reason.to_lowercase().contains("server exited")) {
            self.end(
                state,
                Some(TerminalEnding::of(
                    EndingReason::Completed,
                    "The tmux server has exited.",
                )),
            );
            return;
        }
        // tmux ended the client: its session is over, or another client detached this one.
        state.ended = true;
        let alive = self.options.alive.clone();
        let link = Arc::clone(self);
        let reason = reason.map(str::to_owned);
        self.runtime.spawn(async move {
            let running = match alive {
                Some(alive) => alive().await.ok(),
                None => None,
            };
            link.with(|state| {
                state.ended = false;
                let ending = if running == Some(false) {
                    TerminalEnding::of(EndingReason::Completed, SESSION_ENDED)
                } else {
                    TerminalEnding::of(
                        EndingReason::Disconnected,
                        match &reason {
                            Some(reason) => format!("tmux detached this window: {reason}."),
                            None => "tmux detached this window.".to_owned(),
                        },
                    )
                };
                link.end(state, Some(ending));
            });
        });
    }

    fn end(&self, state: &mut LinkState, ending: Option<TerminalEnding>) {
        if state.ended {
            return;
        }
        state.ended = true;
        state.size_timer += 1;
        state.news_timer += 1;
        state.news_waiting = false;
        let all = terminals(state);
        state.panes.clear();
        state.wanted.clear();
        for terminal in &all {
            self.finish(state, terminal, ending.clone());
        }
        for waiting in std::mem::take(&mut state.drained) {
            let _ = waiting.send(());
        }
        if !self.control.is_closed() {
            state.effects.push(Effect::CloseControl);
        }
        let listeners = std::mem::take(&mut state.close_listeners);
        if !listeners.is_empty() {
            state.effects.push(Effect::Closed(listeners));
        }
    }
}

fn terminals(state: &LinkState) -> Vec<Arc<TerminalInner>> {
    state
        .panes
        .iter()
        .flat_map(|(_, attached)| attached.iter().cloned())
        .collect()
}

fn cell(cells: i64) -> u32 {
    u32::try_from(cells.max(0)).unwrap_or(u32::MAX)
}

/// The reasons a control client could not be started, in words that say what to do about
/// them.
pub fn describe_open_failure(failure: OpenFailure) -> TmuxError {
    let message = match failure {
        OpenFailure::Tmux(error) => return error,
        OpenFailure::Other(message) => message,
    };
    let lower = message.to_lowercase();
    let channel = ["open fail", "prohibited", "resource shortage", "channel"]
        .iter()
        .any(|sign| lower.contains(sign));
    TmuxError::new(
        if channel {
            format!(
                "The SSH server did not open another channel for tmux ({message}). It allows a limited number per connection (MaxSessions in sshd_config)."
            )
        } else {
            format!("Could not start a tmux client: {message}")
        },
        TmuxErrorCode::Connection,
    )
}

/// What a tab hears of its pane, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxTerminalEvent {
    /// What the pane shows: first its screen as it was read, then what it prints.
    Data(Vec<u8>),
    Notice(TmuxTerminalNotice),
    /// The tab is over. Without an ending it was closed by whoever held it, and the pane
    /// runs on. Nothing follows.
    Closed(Option<TerminalEnding>),
}

struct TerminalState {
    session_name: Option<String>,
    /// Until the screen has been drawn, what the pane prints is part of the screen that
    /// will be.
    live: bool,
    paused: bool,
    closed: bool,
    end: Option<TerminalEnding>,
    size: Option<Cells>,
    path: Option<String>,
    /// What nobody has read yet. Rex and tmux can draw a screen and even exit before a tab
    /// attaches (`BufferedTerminal`): it is all still here for the first reader.
    queue: VecDeque<TmuxTerminalEvent>,
    listening: bool,
}

struct TerminalInner {
    link: Arc<LinkInner>,
    pane: String,
    session_id: String,
    block_id: String,
    state: Mutex<TerminalState>,
    wake: Notify,
}

impl TerminalInner {
    fn lock(&self) -> MutexGuard<'_, TerminalState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // --- What the link tells it ------------------------------------------------

    fn push(&self, state: &mut TerminalState, event: TmuxTerminalEvent) {
        state.queue.push_back(event);
        self.wake.notify_one();
    }

    fn emit(&self, state: &mut TerminalState, data: Vec<u8>) {
        if state.closed || data.is_empty() {
            return;
        }
        self.push(state, TmuxTerminalEvent::Data(data));
    }

    fn output(&self, data: &[u8]) {
        let mut state = self.lock();
        if state.live {
            self.emit(&mut state, data.to_vec());
        }
    }

    /// The screen as read just now; from here on the pane's output follows it.
    fn drawn(&self, screen: Vec<u8>, cols: u32, rows: u32) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        self.size(&mut state, cols, rows, true);
        self.emit(&mut state, screen);
        state.live = true;
    }

    fn sized(&self, cols: u32, rows: u32, tell: bool) {
        let mut state = self.lock();
        self.size(&mut state, cols, rows, tell);
    }

    fn size(&self, state: &mut TerminalState, cols: u32, rows: u32, tell: bool) {
        if state.closed {
            return;
        }
        let size = Cells { cols, rows };
        if !tell && state.size == Some(size) {
            return;
        }
        state.size = Some(size);
        self.notice(state, TmuxTerminalNotice::Size { cols, rows });
    }

    /// The folder the pane's program is in. tmux names none where it cannot tell, and the
    /// last one stands.
    fn folder(&self, path: &str) {
        let mut state = self.lock();
        if state.closed || state.path.as_deref() == Some(path) {
            return;
        }
        if !path.starts_with('/') || js::utf16_len(path) > MAX_FOLDER_CHARS {
            return;
        }
        state.path = Some(path.to_owned());
        self.notice(
            &mut state,
            TmuxTerminalNotice::Folder {
                path: path.to_owned(),
            },
        );
    }

    fn renamed(&self, name: &str) {
        let mut state = self.lock();
        state.session_name = Some(name.to_owned());
        self.notice(
            &mut state,
            TmuxTerminalNotice::Renamed {
                name: name.to_owned(),
            },
        );
    }

    fn changed(&self) {
        let mut state = self.lock();
        self.notice(&mut state, TmuxTerminalNotice::Changed);
    }

    fn notice(&self, state: &mut TerminalState, notice: TmuxTerminalNotice) {
        if state.closed {
            return;
        }
        if !state.listening {
            // Only the newest size and folder matter to a listener that arrives later.
            let same = |held: &TmuxTerminalEvent| {
                matches!(
                    (&notice, held),
                    (
                        TmuxTerminalNotice::Size { .. },
                        TmuxTerminalEvent::Notice(TmuxTerminalNotice::Size { .. }),
                    ) | (
                        TmuxTerminalNotice::Folder { .. },
                        TmuxTerminalEvent::Notice(TmuxTerminalNotice::Folder { .. }),
                    )
                )
            };
            state.queue.retain(|held| !same(held));
        }
        self.push(state, TmuxTerminalEvent::Notice(notice));
    }

    /// The tab is over. Says whether it had the client held back, or nothing when it was
    /// over already.
    fn finished(&self, end: Option<TerminalEnding>) -> Option<bool> {
        let mut state = self.lock();
        if state.closed {
            return None;
        }
        state.closed = true;
        state.end = end.clone();
        let paused = std::mem::take(&mut state.paused);
        // What was not read yet stays for a reader that arrives after the program exits.
        self.push(&mut state, TmuxTerminalEvent::Closed(end));
        Some(paused)
    }
}

/// A pane of a tmux session as a byte transport: what a window types goes to the pane as
/// keys, and what the pane prints comes back from the control client its session's tabs
/// share. Dropping it lets go of the pane, which runs on.
pub struct TmuxTerminal {
    inner: Arc<TerminalInner>,
}

impl TmuxTerminal {
    /// tmux's own id of the pane, such as `%7`.
    pub fn pane(&self) -> &str {
        &self.inner.pane
    }

    pub fn session_id(&self) -> &str {
        &self.inner.session_id
    }

    pub fn block_id(&self) -> &str {
        &self.inner.block_id
    }

    pub fn session_name(&self) -> Option<String> {
        self.inner.lock().session_name.clone()
    }

    /// What happened next. Waits for it; nothing once the tab is over and all of it was
    /// read.
    pub async fn next(&self) -> Option<TmuxTerminalEvent> {
        loop {
            {
                let mut state = self.inner.lock();
                state.listening = true;
                if let Some(event) = state.queue.pop_front() {
                    return Some(event);
                }
                if state.closed {
                    return None;
                }
            }
            self.inner.wake.notified().await;
        }
    }

    /// What happened next, if anything has.
    pub fn try_next(&self) -> Option<TmuxTerminalEvent> {
        let mut state = self.inner.lock();
        state.listening = true;
        state.queue.pop_front()
    }

    pub fn write(&self, data: &[u8]) {
        if self.is_closed() || data.is_empty() {
            return;
        }
        self.inner.link.send(&self.inner.pane, data);
    }

    /// Settles once everything written so far has been taken by tmux.
    pub async fn drain(&self) {
        if !self.is_closed() {
            self.inner.link.drain().await;
        }
    }

    pub fn resize(&self, cols: u32, rows: u32) {
        if !self.is_closed() {
            self.inner.link.want(&self.inner.pane, cols, rows);
        }
    }

    /// The colors the window draws this terminal in, as `#rrggbb`.
    pub fn set_colors(&self, foreground: Option<&str>, background: Option<&str>) {
        if !self.is_closed() {
            self.inner
                .link
                .colors(&self.inner.pane, foreground, background);
        }
    }

    pub fn send_break(&self) -> Result<(), String> {
        Err("BREAK is not available in a tmux pane.".to_owned())
    }

    /// Hold back what the session's panes print, all of them: they share one client.
    pub fn pause(&self) {
        {
            let mut state = self.inner.lock();
            if state.paused || state.closed {
                return;
            }
            state.paused = true;
        }
        self.inner.link.control.pause();
    }

    pub fn resume(&self) {
        {
            let mut state = self.inner.lock();
            if !state.paused {
                return;
            }
            state.paused = false;
        }
        self.inner.link.control.resume();
    }

    pub fn is_closed(&self) -> bool {
        self.inner.lock().closed
    }

    /// Why the tab ended, asked once it has. Absent: it was closed, or the session
    /// completed.
    pub fn ending(&self) -> Option<TerminalEnding> {
        self.inner.lock().end.clone()
    }

    /// Detach the tab while the program keeps running on the server.
    pub fn close(&self) {
        self.finish(None);
    }

    pub fn lost(&self, message: &str) {
        self.finish(Some(TerminalEnding::of(
            EndingReason::Disconnected,
            message,
        )));
    }

    fn finish(&self, end: Option<TerminalEnding>) {
        let link = &self.inner.link;
        link.with(|state| link.finish(state, &self.inner, end));
    }
}

impl Drop for TmuxTerminal {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_tmux_tells_of_a_watched_pane() {
        assert_eq!(
            pane_value("muxus-folder $0 @1 2 %3 : /srv/app"),
            Some(("muxus-folder", "%3", "/srv/app"))
        );
        assert_eq!(
            pane_value("muxus $0 @1 2 %3 : vim|notes : more"),
            Some(("muxus", "%3", "vim|notes : more"))
        );
        assert_eq!(pane_value("muxus $0 @1 2 %3 : "), Some(("muxus", "%3", "")));
        for other in [
            "muxus $0 @1 %3 : x",
            "muxus 0 @1 2 %3 : x",
            "muxus $0 @1 2 %3: x",
            "",
        ] {
            assert_eq!(pane_value(other), None, "{other}");
        }
    }

    #[test]
    fn says_what_to_do_about_a_client_that_could_not_be_started() {
        let refused = describe_open_failure(OpenFailure::Other("Channel open failure".into()));
        assert_eq!(refused.code, TmuxErrorCode::Connection);
        assert_eq!(
            refused.message,
            "The SSH server did not open another channel for tmux (Channel open failure). It allows a limited number per connection (MaxSessions in sshd_config)."
        );
        assert_eq!(
            describe_open_failure(OpenFailure::Other("no route".into())).message,
            "Could not start a tmux client: no route"
        );
        let own = TmuxError::new("Could not start tmux: ENOENT", TmuxErrorCode::Connection);
        assert_eq!(describe_open_failure(OpenFailure::Tmux(own.clone())), own);
    }

    #[test]
    fn a_tab_that_came_back_to_nothing_says_what_is_gone() {
        assert_eq!(
            TmuxGone::new(TmuxGoneWhat::Session, Some("deploy")).message,
            "The tmux session deploy has ended. Reconnecting starts it again."
        );
        assert_eq!(
            TmuxGone::new(TmuxGoneWhat::Session, None).message,
            "The tmux session has ended. Reconnecting starts it again."
        );
        assert_eq!(
            TmuxGone::new(TmuxGoneWhat::Terminal, Some("deploy")).message,
            "This terminal was closed on the tmux server. Reconnecting opens a new one."
        );
    }
}
