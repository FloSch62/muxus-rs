//! A tmux small enough to read in one sitting (port of `tests/unit/server/tmux-fake.ts`):
//! sessions of windows of panes, the command line Muxus lists and acts with, and control
//! clients that answer commands in blocks and send notifications, as `tmux -C` does.
//!
//! It is behind the `testing` feature so that the crates that wire tmux up can test against
//! it too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::control::{TmuxOpen, TmuxStream};
use crate::probe::{Probe, ProbeResult, ProbeResults, ProbeRun};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePane {
    /// tmux's own id, such as `%0`. Given by the fake.
    pub id: String,
    pub cols: u32,
    pub rows: u32,
    /// The lines its screen shows.
    pub screen: Vec<String>,
    pub command: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub dead: bool,
    /// The screen of a full-screen program, while one has it.
    pub alternate: Option<Vec<String>>,
    pub cursor: Option<(u32, u32)>,
    /// `pane_program_state`, where a program reports one.
    pub state: Option<String>,
}

impl Default for FakePane {
    fn default() -> Self {
        Self {
            id: String::new(),
            cols: 80,
            rows: 24,
            screen: vec!["$ ".to_owned()],
            command: Some("bash".to_owned()),
            title: None,
            cwd: Some("/home/alice".to_owned()),
            dead: false,
            alternate: None,
            cursor: None,
            state: None,
        }
    }
}

impl FakePane {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn command(mut self, command: &str) -> Self {
        self.command = Some(command.to_owned());
        self
    }

    pub fn title(mut self, title: &str) -> Self {
        self.title = Some(title.to_owned());
        self
    }

    pub fn cwd(mut self, cwd: &str) -> Self {
        self.cwd = Some(cwd.to_owned());
        self
    }

    pub fn state(mut self, state: &str) -> Self {
        self.state = Some(state.to_owned());
        self
    }

    pub fn dead(mut self) -> Self {
        self.dead = true;
        self
    }

    pub fn cols(mut self, cols: u32) -> Self {
        self.cols = cols;
        self
    }

    pub fn rows(mut self, rows: u32) -> Self {
        self.rows = rows;
        self
    }

    pub fn screen(mut self, lines: &[&str]) -> Self {
        self.screen = lines.iter().map(|line| (*line).to_owned()).collect();
        self
    }

    pub fn alternate(mut self, lines: &[&str]) -> Self {
        self.alternate = Some(lines.iter().map(|line| (*line).to_owned()).collect());
        self
    }

    pub fn cursor(mut self, x: u32, y: u32) -> Self {
        self.cursor = Some((x, y));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeWindow {
    pub id: String,
    pub name: String,
    /// Named by a person: tmux no longer renames it after its program.
    pub named: Option<bool>,
    /// Its panes are one above the other; side by side otherwise.
    pub stacked: bool,
    pub panes: Vec<FakePane>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSession {
    pub id: String,
    pub name: String,
    pub windows: Vec<FakeWindow>,
    pub start_key: Option<String>,
}

/// A line of tmux's command parser apart again: its commands, each a list of words.
pub fn tmux_words(line: &str) -> Vec<Vec<String>> {
    let text: Vec<char> = line.chars().collect();
    let mut commands: Vec<Vec<String>> = vec![Vec::new()];
    let mut at = 0;
    while at < text.len() {
        if text[at] == ' ' {
            at += 1;
            continue;
        }
        let mut word = String::new();
        let mut quoted = false;
        while at < text.len() && text[at] != ' ' {
            if text[at] == '\'' {
                let end = text[at + 1..]
                    .iter()
                    .position(|c| *c == '\'')
                    .map_or(text.len(), |length| at + 1 + length);
                word.extend(&text[at + 1..end]);
                at = end + 1;
                quoted = true;
            } else if text[at] == '\\' {
                word.extend(text.get(at + 1));
                at += 2;
            } else {
                word.push(text[at]);
                at += 1;
            }
        }
        if word == ";" && !quoted {
            commands.push(Vec::new());
        } else if let Some(command) = commands.last_mut() {
            command.push(word);
        }
    }
    commands
}

/// What a pane prints, the way a notification carries it.
fn escape_output(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for &byte in data {
        if byte < 0x20 || byte == 0x5c {
            out.extend_from_slice(format!("\\{byte:03o}").as_bytes());
        } else {
            out.push(byte);
        }
    }
    out
}

/// What tmux says when it refuses a command.
struct Refused(String);

struct Client {
    id: u64,
    /// The session it is attached to, by tmux's id.
    session: Option<String>,
    number: u64,
    /// What it reads; gone with the client.
    out: mpsc::UnboundedSender<Vec<u8>>,
    /// What the client asked to be told of in every pane, by the name it gave it: the
    /// format.
    watched: Vec<(String, String)>,
    /// What it was last told, by name and pane.
    told: HashMap<String, String>,
}

impl Client {
    fn line(&self, text: &[u8]) {
        let mut line = text.to_vec();
        line.push(b'\n');
        let _ = self.out.send(line);
    }

    fn block(&mut self, lines: &[String], failed: bool, own: bool) {
        self.number += 1;
        let guard = format!("1796800000 {} {}", self.number, u8::from(own));
        self.line(format!("%begin {guard}").as_bytes());
        for line in lines {
            self.line(line.as_bytes());
        }
        self.line(format!("{} {guard}", if failed { "%error" } else { "%end" }).as_bytes());
    }
}

/// Everything the fake knows. Tests read and change it through [`FakeTmux::with`].
pub struct FakeState {
    pub version: String,
    /// The second its server started.
    pub stamp: String,
    pub installed: bool,
    pub sessions: Vec<FakeSession>,
    /// Whether a window follows the size a control client asks for; false while another
    /// client decides.
    pub follows: bool,
    /// Commands that are refused, by their first word, with what tmux says.
    pub refused: HashMap<String, String>,
    clients: Vec<Client>,
    /// How many control clients were started.
    pub opened: usize,
    /// Every line a control client sent.
    pub lines: Vec<String>,
    /// What was typed into panes: the pane, and the bytes.
    pub keys: Vec<(String, Vec<u8>)>,
    /// The command lines run on the host, as their words after `tmux`.
    pub ran: Vec<Vec<String>>,
    /// How often each probe was run.
    pub probes: HashMap<String, usize>,
    next_session: u32,
    next_window: u32,
    next_pane: u32,
    next_client: u64,
}

/// Where something is: its session, and its window and pane where it is one.
#[derive(Clone, Copy)]
struct At {
    session: usize,
    window: Option<usize>,
    pane: Option<usize>,
}

type Row = HashMap<&'static str, String>;

impl FakeState {
    pub fn add_session(&mut self, name: &str, windows: Vec<Vec<FakePane>>) -> String {
        let id = format!("${}", self.next_session);
        self.next_session += 1;
        self.sessions.push(FakeSession {
            id: id.clone(),
            name: name.to_owned(),
            windows: Vec::new(),
            start_key: None,
        });
        for panes in windows {
            self.add_window(&id, panes);
        }
        id
    }

    /// A new window of a session, with the panes given. Returns its id.
    pub fn add_window(&mut self, session: &str, panes: Vec<FakePane>) -> String {
        let id = format!("@{}", self.next_window);
        self.next_window += 1;
        let panes = panes
            .into_iter()
            .map(|pane| {
                let id = format!("%{}", self.next_pane);
                self.next_pane += 1;
                FakePane { id, ..pane }
            })
            .collect();
        let window = FakeWindow {
            id: id.clone(),
            name: "bash".to_owned(),
            named: None,
            stacked: false,
            panes,
        };
        if let Some(session) = self.sessions.iter_mut().find(|known| known.id == session) {
            session.windows.push(window);
        }
        id
    }

    /// A session by tmux's id or by its name.
    pub fn session(&mut self, own: &str) -> &mut FakeSession {
        self.sessions
            .iter_mut()
            .find(|session| session.id == own || session.name == own)
            .unwrap_or_else(|| panic!("no session {own}"))
    }

    /// A pane by tmux's id.
    pub fn pane(&mut self, own: &str) -> &mut FakePane {
        self.sessions
            .iter_mut()
            .flat_map(|session| session.windows.iter_mut())
            .flat_map(|window| window.panes.iter_mut())
            .find(|pane| pane.id == own)
            .unwrap_or_else(|| panic!("no pane {own}"))
    }

    fn find(&self, own: &str) -> Option<At> {
        for (s, session) in self.sessions.iter().enumerate() {
            if session.id == own || session.name == own {
                return Some(At {
                    session: s,
                    window: None,
                    pane: None,
                });
            }
            for (w, window) in session.windows.iter().enumerate() {
                if window.id == own {
                    return Some(At {
                        session: s,
                        window: Some(w),
                        pane: None,
                    });
                }
                if let Some(p) = window.panes.iter().position(|pane| pane.id == own) {
                    return Some(At {
                        session: s,
                        window: Some(w),
                        pane: Some(p),
                    });
                }
            }
        }
        None
    }

    /// A window's layout the way tmux writes it: its panes side by side, or one above the
    /// other.
    pub fn layout(window: &FakeWindow) -> String {
        let number = |pane: &FakePane| pane.id[1..].to_owned();
        let borders = window.panes.len().saturating_sub(1) as u32;
        if window.stacked && window.panes.len() > 1 {
            let width = window.panes.iter().map(|pane| pane.cols).max().unwrap_or(0);
            let height = window.panes.iter().map(|pane| pane.rows).sum::<u32>() + borders;
            let mut top = 0;
            let stack: Vec<String> = window
                .panes
                .iter()
                .map(|pane| {
                    let boxed = format!("{width}x{},0,{top},{}", pane.rows, number(pane));
                    top += pane.rows + 1;
                    boxed
                })
                .collect();
            return format!("c1a2,{width}x{height},0,0[{}]", stack.join(","));
        }
        let rows = window.panes.iter().map(|pane| pane.rows).max().unwrap_or(0);
        let cols = window.panes.iter().map(|pane| pane.cols).sum::<u32>() + borders;
        if let [only] = window.panes.as_slice() {
            return format!("c1a2,{cols}x{rows},0,0,{}", number(only));
        }
        let mut left = 0;
        let boxes: Vec<String> = window
            .panes
            .iter()
            .map(|pane| {
                let boxed = format!("{}x{},{left},0,{}", pane.cols, pane.rows, number(pane));
                left += pane.cols + 1;
                boxed
            })
            .collect();
        format!("c1a2,{cols}x{rows},0,0{{{}}}", boxes.join(","))
    }

    fn row(&self, session: &FakeSession, window: &FakeWindow, pane: &FakePane) -> Row {
        let (x, y) = pane.cursor.unwrap_or((2, 0));
        let flag = |on: bool| if on { "1" } else { "0" }.to_owned();
        let text = |value: &Option<String>| value.clone().unwrap_or_default();
        let first_window = session.windows.first().map(|first| &first.id);
        let first_pane = window.panes.first().map(|first| &first.id);
        HashMap::from([
            ("start_time", self.stamp.clone()),
            ("session_id", session.id.clone()),
            ("session_name", session.name.clone()),
            ("@muxus-start", text(&session.start_key)),
            ("window_id", window.id.clone()),
            ("window_name", window.name.clone()),
            ("automatic-rename", flag(window.named != Some(true))),
            ("window_active", flag(first_window == Some(&window.id))),
            ("window_layout", Self::layout(window)),
            ("pane_id", pane.id.clone()),
            ("pane_active", flag(first_pane == Some(&pane.id))),
            ("pane_dead", flag(pane.dead)),
            ("pane_width", pane.cols.to_string()),
            ("pane_height", pane.rows.to_string()),
            ("pane_current_command", text(&pane.command)),
            ("pane_program_state", text(&pane.state)),
            ("host", "build-01.example.test".to_owned()),
            ("host_short", "build-01".to_owned()),
            (
                "pane_title",
                pane.title.clone().unwrap_or_else(|| "build-01".to_owned()),
            ),
            ("pane_current_path", text(&pane.cwd)),
            ("cursor_x", x.to_string()),
            ("cursor_y", y.to_string()),
            ("alternate_on", flag(pane.alternate.is_some())),
            ("alternate_saved_x", "0".to_owned()),
            ("alternate_saved_y", "0".to_owned()),
            ("history_size", "0".to_owned()),
            ("cursor_flag", "1".to_owned()),
            ("wrap_flag", "1".to_owned()),
            ("scroll_region_upper", "0".to_owned()),
            (
                "scroll_region_lower",
                pane.rows.saturating_sub(1).to_string(),
            ),
        ])
    }

    fn rows(&self, sessions: &[FakeSession]) -> Vec<Row> {
        sessions
            .iter()
            .flat_map(|session| {
                session.windows.iter().flat_map(move |window| {
                    window
                        .panes
                        .iter()
                        .map(move |pane| self.row(session, window, pane))
                })
            })
            .collect()
    }

    /// The row of the pane at a place, where there is one.
    fn row_at(&self, at: At) -> Option<Row> {
        let session = self.sessions.get(at.session)?;
        let window = session.windows.get(at.window?)?;
        Some(self.row(session, window, window.panes.get(at.pane?)?))
    }

    fn format(format: &str, row: &Row) -> String {
        // What this tmux does not know it leaves empty, as a real one does.
        let mut out = String::new();
        let mut rest = format;
        while let Some(start) = rest.find("#{") {
            let Some(length) = rest[start + 2..].find('}').filter(|length| *length > 0) else {
                break;
            };
            let name = &rest[start + 2..start + 2 + length];
            out.push_str(&rest[..start]);
            match row.get(name) {
                Some(value) => out.push_str(value),
                None if name.ends_with("_flag") => out.push('0'),
                None => {}
            }
            rest = &rest[start + 2 + length + 1..];
        }
        out.push_str(rest);
        out
    }

    fn notify_all(&self, line: &str) {
        for client in &self.clients {
            client.line(line.as_bytes());
        }
    }

    /// Something changed that clients are told of: a window's size or its panes.
    fn changed(&self, window: &FakeWindow) {
        let layout = Self::layout(window);
        self.notify_all(&format!("%layout-change {} {layout} {layout} *", window.id));
    }

    /// Tell the clients what changed of what they watch in their session's panes. tmux
    /// looks once a second; here a test says when.
    pub fn look(&mut self) {
        let mut tell: Vec<(usize, String, String, String)> = Vec::new();
        for (at, client) in self.clients.iter().enumerate() {
            let Some(session) = self
                .sessions
                .iter()
                .find(|known| Some(&known.id) == client.session.as_ref())
            else {
                continue;
            };
            for (name, format) in &client.watched {
                for (index, window) in session.windows.iter().enumerate() {
                    for pane in &window.panes {
                        let value = Self::format(format, &self.row(session, window, pane));
                        let key = format!("{name} {}", pane.id);
                        if client.told.get(&key) == Some(&value) {
                            continue;
                        }
                        let line = format!(
                            "%subscription-changed {name} {} {} {index} {} : {value}",
                            session.id, window.id, pane.id
                        );
                        tell.push((at, key, value, line));
                    }
                }
            }
        }
        for (at, key, value, line) in tell {
            let client = &mut self.clients[at];
            client.told.insert(key, value);
            client.line(line.as_bytes());
        }
    }

    /// A pane's program ended and tmux closed the pane.
    pub fn close_pane(&mut self, own: &str) {
        let Some(At {
            session,
            window: Some(window),
            pane: Some(pane),
        }) = self.find(own)
        else {
            return;
        };
        self.sessions[session].windows[window].panes.remove(pane);
        if !self.sessions[session].windows[window].panes.is_empty() {
            self.changed(&self.sessions[session].windows[window]);
            return;
        }
        let closed = self.sessions[session].windows.remove(window);
        self.notify_all(&format!("%window-close {}", closed.id));
        if self.sessions[session].windows.is_empty() {
            let id = self.sessions[session].id.clone();
            self.end_session(&id);
        }
    }

    pub fn end_session(&mut self, own: &str) {
        let Some(at) = self
            .sessions
            .iter()
            .position(|session| session.id == own || session.name == own)
        else {
            return;
        };
        let ended = self.sessions.remove(at);
        let attached: Vec<u64> = self
            .clients
            .iter()
            .filter(|client| client.session.as_ref() == Some(&ended.id))
            .map(|client| client.id)
            .collect();
        for client in attached {
            self.exit(client, None);
        }
    }

    fn client(&mut self, id: u64) -> Option<&mut Client> {
        self.clients.iter_mut().find(|client| client.id == id)
    }

    /// tmux ends a client, saying why where it has a reason.
    fn exit(&mut self, id: u64, reason: Option<&str>) {
        if let Some(client) = self.client(id) {
            let line = match reason {
                Some(reason) => format!("%exit {reason}"),
                None => "%exit".to_owned(),
            };
            client.line(line.as_bytes());
        }
        self.leave(id);
    }

    /// The client is gone: what it reads ends.
    fn leave(&mut self, id: u64) {
        self.clients.retain(|client| client.id != id);
    }

    fn option<'a>(words: &'a [String], flag: &str) -> Option<&'a str> {
        let at = words.iter().position(|word| word == flag)?;
        words.get(at + 1).map(String::as_str)
    }

    /// One command, from a control client or from the command line. What it prints, or
    /// what tmux says when it refuses.
    pub fn command(
        &mut self,
        words: &[String],
        client: Option<u64>,
    ) -> Result<Vec<String>, String> {
        self.run(words, client).map_err(|Refused(said)| said)
    }

    fn run(&mut self, words: &[String], client: Option<u64>) -> Result<Vec<String>, Refused> {
        let name = words.first().map_or("", String::as_str);
        if let Some(refusal) = self.refused.get(name) {
            return Err(Refused(refusal.clone()));
        }
        let has = |flag: &str| words.iter().any(|word| word == flag);
        let target = Self::option(words, "-t");
        let format = Self::option(words, "-F");
        let last = words.last().map_or("", String::as_str);
        let own_session = client
            .and_then(|id| self.clients.iter().find(|client| client.id == id))
            .and_then(|client| client.session.clone());
        let no_pane = || Refused(format!("can't find pane: {}", target.unwrap_or("")));
        let no_window = || Refused(format!("can't find window: {}", target.unwrap_or("")));
        let no_session = || Refused(format!("can't find session: {}", target.unwrap_or("")));
        let printed = |row: Option<Row>| match (format, row) {
            (Some(format), Some(row)) => vec![Self::format(format, &row)],
            _ => Vec::new(),
        };
        match name {
            "list-panes" => {
                let format = format.unwrap_or("");
                if has("-a") {
                    return Ok(self
                        .rows(&self.sessions)
                        .iter()
                        .map(|row| Self::format(format, row))
                        .collect());
                }
                let session = own_session
                    .and_then(|own| self.sessions.iter().find(|session| session.id == own))
                    .ok_or_else(|| Refused("no current session".to_owned()))?;
                Ok(self
                    .rows(std::slice::from_ref(session))
                    .iter()
                    .map(|row| Self::format(format, row))
                    .collect())
            }
            "display-message" => {
                let Some(target) = target else {
                    let session = own_session
                        .and_then(|own| self.sessions.iter().position(|session| session.id == own))
                        .or((!self.sessions.is_empty()).then_some(0));
                    let row = session.and_then(|session| {
                        self.row_at(At {
                            session,
                            window: Some(0),
                            pane: Some(0),
                        })
                    });
                    let row =
                        row.unwrap_or_else(|| HashMap::from([("start_time", self.stamp.clone())]));
                    return Ok(vec![Self::format(last, &row)]);
                };
                let row = self
                    .find(target)
                    .and_then(|at| self.row_at(at))
                    .ok_or_else(|| Refused(format!("can't find pane: {target}")))?;
                Ok(vec![Self::format(last, &row)])
            }
            "capture-pane" => {
                let at = target.and_then(|target| self.find(target));
                let Some(At {
                    session,
                    window: Some(window),
                    pane: Some(pane),
                }) = at
                else {
                    return Err(no_pane());
                };
                let pane = &self.sessions[session].windows[window].panes[pane];
                // What arrived of a sequence that is not complete: nothing here.
                if has("-P") {
                    return Ok(Vec::new());
                }
                // `-a` reads the screen a full-screen program covers.
                match &pane.alternate {
                    Some(alternate) if !has("-a") => Ok(alternate.clone()),
                    _ => Ok(pane.screen.clone()),
                }
            }
            "send-keys" => {
                let at = words.iter().position(|word| word == "-t");
                let pane = at
                    .and_then(|at| words.get(at + 1))
                    .cloned()
                    .unwrap_or_default();
                if !self.find(&pane).is_some_and(|found| found.pane.is_some()) {
                    return Err(Refused(format!("can't find pane: {pane}")));
                }
                let bytes = words[at.map_or(words.len(), |at| at + 2)..]
                    .iter()
                    .filter_map(|byte| u8::from_str_radix(byte, 16).ok())
                    .collect();
                self.keys.push((pane, bytes));
                Ok(Vec::new())
            }
            "refresh-client" => {
                // `name:%*:format`: every pane of the session, and a format that may hold
                // a colon.
                if let Some((name, format)) =
                    Self::option(words, "-B").and_then(|watch| watch.split_once(":%*:"))
                    && !name.is_empty()
                    && !name.contains(':')
                {
                    let (name, format) = (name.to_owned(), format.to_owned());
                    if let Some(client) = client.and_then(|id| self.client(id)) {
                        client.watched.retain(|(known, _)| *known != name);
                        client.watched.push((name, format));
                    }
                    return Ok(Vec::new());
                }
                let Some(size) = Self::option(words, "-C") else {
                    return Ok(Vec::new());
                };
                let (window, size) = match size.split_once(':') {
                    Some((window, size)) => (Some(window), size),
                    None => (None, size),
                };
                let sized = size.split_once('x').and_then(|(cols, rows)| {
                    Some((cols.parse::<u32>().ok()?, rows.parse::<u32>().ok()?))
                });
                let Some((cols, rows)) = sized else {
                    return Ok(Vec::new());
                };
                if !self.follows {
                    return Ok(Vec::new());
                }
                let windows: Vec<(usize, usize)> = match window {
                    Some(window) => self
                        .find(window)
                        .and_then(|at| Some((at.session, at.window?)))
                        .into_iter()
                        .collect(),
                    None => own_session
                        .and_then(|own| self.sessions.iter().position(|session| session.id == own))
                        .map(|session| {
                            (0..self.sessions[session].windows.len())
                                .map(|window| (session, window))
                                .collect()
                        })
                        .unwrap_or_default(),
                };
                for (session, window) in windows {
                    let known = &mut self.sessions[session].windows[window];
                    let [pane] = known.panes.as_mut_slice() else {
                        continue;
                    };
                    if pane.cols == cols && pane.rows == rows {
                        continue;
                    }
                    pane.cols = cols;
                    pane.rows = rows;
                    self.changed(&self.sessions[session].windows[window]);
                }
                Ok(Vec::new())
            }
            "resize-pane" => {
                let at = target.and_then(|target| self.find(target));
                let Some(At {
                    session,
                    window: Some(window),
                    pane: Some(pane),
                }) = at
                else {
                    return Err(no_pane());
                };
                let cols = Self::option(words, "-x").and_then(|cols| cols.parse::<u32>().ok());
                let rows = Self::option(words, "-y").and_then(|rows| rows.parse::<u32>().ok());
                let known = &mut self.sessions[session].windows[window];
                let stacked = known.stacked;
                // Across the split every pane is as large as its neighbours.
                for (index, other) in known.panes.iter_mut().enumerate() {
                    if let Some(cols) = cols
                        && (stacked || index == pane)
                    {
                        other.cols = cols;
                    }
                    if let Some(rows) = rows
                        && (!stacked || index == pane)
                    {
                        other.rows = rows;
                    }
                }
                self.changed(&self.sessions[session].windows[window]);
                Ok(Vec::new())
            }
            "split-window" => {
                let at = target.and_then(|target| self.find(target));
                let Some(At {
                    session,
                    window: Some(window),
                    pane: Some(pane),
                }) = at
                else {
                    return Err(no_pane());
                };
                let stacked = has("-v");
                let id = format!("%{}", self.next_pane);
                let known = &mut self.sessions[session].windows[window];
                if known.panes.len() > 1 && known.stacked != stacked {
                    return Err(Refused("this tmux splits a window one way".to_owned()));
                }
                let from = &mut known.panes[pane];
                let room = if stacked { from.rows } else { from.cols };
                if room < 3 {
                    return Err(Refused("no space for new pane".to_owned()));
                }
                // Half of the pane's room each, and a cell for the border between them.
                let half = (room - 1) / 2;
                let mut made = FakePane {
                    id,
                    screen: vec!["$ ".to_owned()],
                    command: Some("bash".to_owned()),
                    alternate: None,
                    ..from.clone()
                };
                if stacked {
                    made.rows = half;
                    from.rows = room - 1 - half;
                } else {
                    made.cols = half;
                    from.cols = room - 1 - half;
                }
                self.next_pane += 1;
                known.stacked = stacked;
                let place = pane + usize::from(!has("-b"));
                known.panes.insert(place, made);
                self.changed(&self.sessions[session].windows[window]);
                Ok(printed(self.row_at(At {
                    session,
                    window: Some(window),
                    pane: Some(place),
                })))
            }
            "new-session" => {
                let wanted = Self::option(words, "-s").map(str::to_owned);
                if let Some(wanted) = &wanted
                    && self.sessions.iter().any(|session| session.name == *wanted)
                {
                    return Err(Refused(format!("duplicate session: {wanted}")));
                }
                let name = wanted.unwrap_or_else(|| self.sessions.len().to_string());
                let size = Self::option(words, "-x")
                    .zip(Self::option(words, "-y"))
                    .and_then(|(cols, rows)| {
                        Some((cols.parse::<u32>().ok()?, rows.parse::<u32>().ok()?))
                    });
                self.add_session(&name, vec![vec![FakePane::new()]]);
                let session = self.sessions.len() - 1;
                if let Some((cols, rows)) = size {
                    let pane = &mut self.sessions[session].windows[0].panes[0];
                    pane.cols = cols;
                    pane.rows = rows;
                }
                Ok(printed(self.row_at(At {
                    session,
                    window: Some(0),
                    pane: Some(0),
                })))
            }
            "new-window" => {
                let found = target
                    .and_then(|target| self.find(target.strip_suffix(':').unwrap_or(target)))
                    .ok_or_else(no_session)?;
                let session = self.sessions[found.session].id.clone();
                let window = self.add_window(&session, vec![FakePane::new()]);
                self.notify_all(&format!("%window-add {window}"));
                Ok(printed(self.row_at(At {
                    session: found.session,
                    window: Some(self.sessions[found.session].windows.len() - 1),
                    pane: Some(0),
                })))
            }
            "set-option" => {
                let found = target
                    .and_then(|target| self.find(target))
                    .ok_or_else(no_session)?;
                if has("automatic-rename")
                    && let Some(window) = found.window
                {
                    self.sessions[found.session].windows[window].named = Some(false);
                }
                if let Some(key) = words.iter().position(|word| word == "@muxus-start") {
                    self.sessions[found.session].start_key = words.get(key + 1).cloned();
                }
                Ok(Vec::new())
            }
            "rename-session" => {
                let found = target
                    .and_then(|target| self.find(target))
                    .ok_or_else(no_session)?;
                let session = &mut self.sessions[found.session];
                session.name = last.to_owned();
                let told = format!("%session-renamed {} {}", session.id, session.name);
                self.notify_all(&told);
                Ok(Vec::new())
            }
            "rename-window" => {
                let found = target.and_then(|target| self.find(target));
                let Some(At {
                    session,
                    window: Some(window),
                    ..
                }) = found
                else {
                    return Err(no_window());
                };
                let window = &mut self.sessions[session].windows[window];
                window.name = last.to_owned();
                window.named = Some(true);
                Ok(Vec::new())
            }
            "kill-pane" => {
                let target = target.unwrap_or("");
                if !self.find(target).is_some_and(|found| found.pane.is_some()) {
                    return Err(no_pane());
                }
                self.close_pane(target);
                Ok(Vec::new())
            }
            "kill-window" => {
                let found = target.and_then(|target| self.find(target));
                let Some(At {
                    session,
                    window: Some(window),
                    ..
                }) = found
                else {
                    return Err(no_window());
                };
                let panes: Vec<String> = self.sessions[session].windows[window]
                    .panes
                    .iter()
                    .map(|pane| pane.id.clone())
                    .collect();
                for pane in panes {
                    self.close_pane(&pane);
                }
                Ok(Vec::new())
            }
            "kill-session" => {
                let found = target
                    .and_then(|target| self.find(target))
                    .ok_or_else(no_session)?;
                let session = self.sessions[found.session].id.clone();
                self.end_session(&session);
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    /// What a control client wrote, line by line.
    fn read(&mut self, client: u64, line: &str) {
        if line.is_empty() {
            self.leave(client);
            return;
        }
        self.lines.push(line.to_owned());
        for words in tmux_words(line) {
            let answer = self.run(&words, Some(client));
            let Some(known) = self.client(client) else {
                return;
            };
            match answer {
                Ok(lines) => known.block(&lines, false, true),
                Err(Refused(said)) => {
                    known.block(&[said], true, true);
                    // tmux does not run what follows a command that failed.
                    break;
                }
            }
        }
    }

    fn probe(&mut self, probe: &Probe) -> ProbeResult {
        if !self.installed {
            return ProbeResult::Missing;
        }
        let argv = &probe.argv;
        if argv.first().map(String::as_str) == Some("tmux")
            && argv.get(1).map(String::as_str) == Some("-V")
        {
            return ProbeResult::ran(&format!("{}\n", self.version), 0, "");
        }
        // `sh -c <script> muxus [stamp] -u <command…>`
        let script = argv.get(2).map_or("", String::as_str);
        let mut words = argv.get(4..).unwrap_or(&[]);
        if script.contains("exit 77") {
            if words.first() != Some(&self.stamp) || self.sessions.is_empty() {
                return ProbeResult::ran("", 77, "");
            }
            words = &words[1..];
        }
        if words.first().map(String::as_str) == Some("-u") {
            words = &words[1..];
        }
        self.ran.push(words.to_vec());
        if self.sessions.is_empty() && words.first().map(String::as_str) == Some("list-panes") {
            return ProbeResult::ran("", 1, "no server running on /tmp/tmux-1000/default");
        }
        match self.run(words, None) {
            Ok(lines) if lines.is_empty() => ProbeResult::ran("", 0, ""),
            Ok(lines) => ProbeResult::ran(&format!("{}\n", lines.join("\n")), 0, ""),
            Err(Refused(said)) => ProbeResult::ran("", 1, &said),
        }
    }
}

/// A control client of the fake, as a test holds it.
#[derive(Clone)]
pub struct FakeTmuxClient {
    tmux: FakeTmux,
    id: u64,
}

impl FakeTmuxClient {
    /// The client detached or its stream was ended.
    pub fn gone(&self) -> bool {
        !self
            .tmux
            .lock()
            .clients
            .iter()
            .any(|client| client.id == self.id)
    }

    /// A pane printed something.
    pub fn output(&self, pane: &str, data: impl AsRef<[u8]>) {
        let mut line = format!("%output {pane} ").into_bytes();
        line.extend(escape_output(data.as_ref()));
        if let Some(client) = self.tmux.lock().client(self.id) {
            client.line(&line);
        }
    }

    pub fn notify(&self, line: &str) {
        if let Some(client) = self.tmux.lock().client(self.id) {
            client.line(line.as_bytes());
        }
    }

    /// A block for a command another client ran: nothing this one asked for.
    pub fn foreign(&self, lines: &[&str]) {
        let lines: Vec<String> = lines.iter().map(|line| (*line).to_owned()).collect();
        if let Some(client) = self.tmux.lock().client(self.id) {
            client.block(&lines, false, false);
        }
    }

    /// tmux ends the client, saying why where it has a reason.
    pub fn exit(&self, reason: Option<&str>) {
        self.tmux.lock().exit(self.id, reason);
    }

    /// The stream breaks off without a word.
    pub fn drop_stream(&self) {
        self.tmux.lock().leave(self.id);
    }

    /// What the client asked to be told of, by the name it gave it.
    pub fn watched(&self) -> Vec<(String, String)> {
        self.tmux
            .lock()
            .client(self.id)
            .map(|client| client.watched.clone())
            .unwrap_or_default()
    }
}

/// The fake, as tests and what is tested share it.
#[derive(Clone)]
pub struct FakeTmux {
    state: Arc<Mutex<FakeState>>,
}

impl Default for FakeTmux {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeTmux {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                version: "tmux 3.4".to_owned(),
                stamp: "1796800000".to_owned(),
                installed: true,
                sessions: Vec::new(),
                follows: true,
                refused: HashMap::new(),
                clients: Vec::new(),
                opened: 0,
                lines: Vec::new(),
                keys: Vec::new(),
                ran: Vec::new(),
                probes: HashMap::new(),
                next_session: 0,
                next_window: 0,
                next_pane: 0,
                next_client: 0,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Read or change what the fake knows.
    pub fn with<R>(&self, work: impl FnOnce(&mut FakeState) -> R) -> R {
        work(&mut self.lock())
    }

    /// A session with one window per list of panes. Returns tmux's id for it.
    pub fn add_session(&self, name: &str, windows: Vec<Vec<FakePane>>) -> String {
        self.lock().add_session(name, windows)
    }

    /// A session with one window of one pane.
    pub fn add_plain_session(&self, name: &str) -> String {
        self.add_session(name, vec![vec![FakePane::new()]])
    }

    pub fn command(&self, words: &[&str]) -> Result<Vec<String>, String> {
        let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        self.lock().command(&words, None)
    }

    pub fn look(&self) {
        self.lock().look();
    }

    pub fn close_pane(&self, own: &str) {
        self.lock().close_pane(own);
    }

    pub fn end_session(&self, own: &str) {
        self.lock().end_session(own);
    }

    /// The control clients that are attached, in the order they attached.
    pub fn clients(&self) -> Vec<FakeTmuxClient> {
        self.lock()
            .clients
            .iter()
            .map(|client| FakeTmuxClient {
                tmux: self.clone(),
                id: client.id,
            })
            .collect()
    }

    /// The control client that attached first of those that are attached.
    pub fn client(&self) -> FakeTmuxClient {
        self.clients()
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no control client is attached"))
    }

    /// How often a probe was run.
    pub fn probed(&self, id: &str) -> usize {
        self.lock().probes.get(id).copied().unwrap_or(0)
    }

    /// The words of the command line that was run last.
    pub fn last_ran(&self) -> Vec<String> {
        self.lock().ran.last().cloned().unwrap_or_default()
    }

    /// Starts control clients, as `tmux -C attach-session -t <id>` over a channel would.
    pub fn open(&self) -> TmuxOpen {
        let tmux = self.clone();
        Arc::new(move |argv: Vec<String>| {
            let tmux = tmux.clone();
            Box::pin(async move {
                let (ours, theirs) = tokio::io::duplex(64 * 1024);
                let (mut from_client, mut to_client) = tokio::io::split(ours);
                let (reader, writer) = tokio::io::split(theirs);
                let (out, mut written) = mpsc::unbounded_channel::<Vec<u8>>();
                let id = {
                    let mut state = tmux.lock();
                    state.opened += 1;
                    state.next_client += 1;
                    let id = state.next_client;
                    let wanted = argv
                        .iter()
                        .position(|word| word == "-t")
                        .and_then(|at| argv.get(at + 1));
                    let session = state
                        .sessions
                        .iter()
                        .find(|session| Some(&session.id) == wanted)
                        .map(|session| session.id.clone());
                    let mut client = Client {
                        id,
                        session,
                        number: 0,
                        out,
                        watched: Vec::new(),
                        told: HashMap::new(),
                    };
                    // The block that answers the command the client was started with.
                    if client.session.is_some() {
                        client.block(&[], false, true);
                        state.clients.push(client);
                    } else {
                        client.block(&["can't find session: gone".to_owned()], true, true);
                    }
                    id
                };
                // What is written here the client reads, until the fake lets go of it.
                tokio::spawn(async move {
                    while let Some(bytes) = written.recv().await {
                        if to_client.write_all(&bytes).await.is_err() {
                            return;
                        }
                    }
                    let _ = to_client.shutdown().await;
                });
                // What the client writes is read here.
                tokio::spawn(async move {
                    let mut pending: Vec<u8> = Vec::new();
                    let mut buffer = vec![0u8; 16 * 1024];
                    loop {
                        match from_client.read(&mut buffer).await {
                            Ok(0) | Err(_) => break,
                            Ok(count) => pending.extend_from_slice(&buffer[..count]),
                        }
                        while let Some(end) = pending.iter().position(|byte| *byte == b'\n') {
                            let line: Vec<u8> = pending.drain(..=end).collect();
                            let line =
                                String::from_utf8_lossy(&line[..line.len() - 1]).into_owned();
                            tmux.lock().read(id, &line);
                        }
                    }
                    tmux.lock().leave(id);
                });
                Ok(TmuxStream::new(reader, writer))
            })
        })
    }

    /// Runs tmux from the command line, as the probes of a host do.
    pub fn run(&self) -> ProbeRun {
        let tmux = self.clone();
        Arc::new(move |probes: Vec<Probe>| {
            let tmux = tmux.clone();
            Box::pin(async move {
                let mut state = tmux.lock();
                let mut results = ProbeResults::new();
                for probe in &probes {
                    *state.probes.entry(probe.id.clone()).or_insert(0) += 1;
                    let result = state.probe(probe);
                    results.insert(probe.id.clone(), result);
                }
                Ok(results)
            })
        })
    }
}
