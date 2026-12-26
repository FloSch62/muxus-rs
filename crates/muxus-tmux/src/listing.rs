//! What a host's tmux keeps running, read with tmux's own command line (port of
//! `server/src/tmux/listing.ts`): one command lists every pane of every session, and each
//! action is one more. Nothing is attached for it, so it works wherever commands run.

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use muxus_core::environments::shell_quote;
use muxus_core::js;
use muxus_core::tmux::{
    ProgramStatus, SessionLayout, SessionServer, SplitSide, TmuxAction, TmuxActionResponse,
    TmuxEnvironment, TmuxMade, TmuxPane, TmuxReadingResponse, TmuxSession, TmuxWindow,
};

use crate::layout::{parse_tmux_layout, to_session_layout};
use crate::probe::{Probe, ProbeResult, ProbeRun, probe_failure};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TmuxVersion {
    pub major: u32,
    pub minor: u32,
}

/// The oldest tmux a tab attaches to: control clients are told apart from 3.2 on.
pub const TMUX_MIN_VERSION: TmuxVersion = TmuxVersion { major: 3, minor: 2 };

/// What a tmux says it is: the word after its name, and the numbers in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaidVersion {
    pub text: Option<String>,
    pub version: Option<TmuxVersion>,
}

/// `tmux 3.4`, `tmux 3.3a`, `tmux next-3.5`: the numbers, or nothing for a build that has
/// none.
pub fn parse_tmux_version(text: Option<&str>) -> SaidVersion {
    let text = text.unwrap_or("");
    // The first line that starts with `tmux` and a blank; the word after it.
    let mut starts = std::iter::once(0).chain(
        text.char_indices()
            .filter(|(_, c)| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .map(|(index, c)| index + c.len_utf8()),
    );
    let said = starts.find_map(|start| {
        let rest = text[start..].strip_prefix("tmux")?;
        let word = js::js_trim_start(rest);
        if word.len() == rest.len() {
            return None;
        }
        let end = word.find(js::is_js_whitespace).unwrap_or(word.len());
        (end > 0).then(|| &word[..end])
    });
    let Some(said) = said else {
        return SaidVersion::default();
    };
    SaidVersion {
        text: Some(said.to_owned()),
        version: numbers(said),
    }
}

/// The first `digits.digits` of a word.
fn numbers(said: &str) -> Option<TmuxVersion> {
    let bytes = said.as_bytes();
    let run = |from: usize| {
        bytes[from..]
            .iter()
            .position(|byte| !byte.is_ascii_digit())
            .map_or(bytes.len(), |length| from + length)
    };
    let mut at = 0;
    while at < bytes.len() {
        if !bytes[at].is_ascii_digit() {
            at += 1;
            continue;
        }
        let end = run(at);
        if bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
            let number = |text: &str| text.parse::<u32>().unwrap_or(u32::MAX);
            return Some(TmuxVersion {
                major: number(&said[at..end]),
                minor: number(&said[end + 1..run(end + 1)]),
            });
        }
        at = end;
    }
    None
}

/// Whether a tmux is at least a version. One that names no number is a build from its
/// sources, and new.
pub fn tmux_at_least(version: Option<TmuxVersion>, major: u32, minor: u32) -> bool {
    let Some(version) = version else {
        return true;
    };
    version.major > major || (version.major == major && version.minor >= minor)
}

// --- Ids ---------------------------------------------------------------------

/// The id Muxus gives something tmux numbers: the second its server started, then tmux's
/// id.
pub fn tmux_id(stamp: &str, own: &str) -> String {
    format!("{stamp}{own}")
}

/// An id apart again: the server it belongs to, and what that server calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxIdParts {
    pub stamp: String,
    pub own: String,
}

pub fn split_tmux_id(id: &str) -> Option<TmuxIdParts> {
    if !muxus_core::tmux::is_tmux_id(id) {
        return None;
    }
    let sigil = id.find(['$', '@', '%'])?;
    Some(TmuxIdParts {
        stamp: id[..sigil].to_owned(),
        own: id[sigil..].to_owned(),
    })
}

// --- Reading -----------------------------------------------------------------

/// A session's user option that names the tab a session was started for.
pub const START_KEY_OPTION: &str = "@muxus-start";

const FIELDS: [&str; 22] = [
    "start_time",
    "session_id",
    "session_name",
    START_KEY_OPTION,
    "window_id",
    "window_name",
    "automatic-rename",
    "window_active",
    "window_layout",
    "pane_id",
    "pane_active",
    "pane_dead",
    "pane_width",
    "pane_height",
    "pane_current_command",
    "pane_program_state",
    "pane_program_name",
    "pane_program_message",
    "host",
    "host_short",
    "pane_title",
    "pane_current_path",
];

/// One line of the list, its fields by name.
struct Row<'a>(Vec<&'a str>);

impl<'a> Row<'a> {
    fn get(&self, field: &str) -> &'a str {
        FIELDS
            .iter()
            .position(|name| *name == field)
            .and_then(|index| self.0.get(index).copied())
            .unwrap_or("")
    }
}

/// One line per pane, its fields apart by tabs. Names and titles hold no tab: tmux keeps
/// control characters out of them.
pub static TMUX_LIST_FORMAT: LazyLock<String> = LazyLock::new(|| format_of(&FIELDS));

fn format_of(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|field| format!("#{{{field}}}"))
        .collect::<Vec<_>>()
        .join("\t")
}

/// tmux as a host's user would run it by hand. A Muxus started from inside a tmux pane
/// carries that pane's `TMUX` along, which would point every command at that pane's server
/// and make an attach refuse to nest.
pub(crate) const OWN_SERVER: &str = "unset TMUX TMUX_PANE";

pub const TMUX_VERSION_PROBE_ID: &str = "tmux-version";
pub const TMUX_LIST_PROBE_ID: &str = "tmux-list";

pub fn tmux_version_probe() -> Probe {
    Probe::new(TMUX_VERSION_PROBE_ID, &["tmux", "-V"])
}

/// `-u`: tmux prints names as they are instead of replacing what is not ASCII.
pub fn tmux_list_probe() -> Probe {
    Probe::new(
        TMUX_LIST_PROBE_ID,
        &[
            "sh",
            "-c",
            &format!("{OWN_SERVER}; exec tmux \"$@\""),
            "muxus",
            "-u",
            "list-panes",
            "-a",
            "-F",
            &TMUX_LIST_FORMAT,
        ],
    )
}

/// What tmux says when no server runs for the user: nothing is kept, and nothing is wrong.
fn no_server(said: &str) -> bool {
    let lower = said.to_lowercase();
    [
        "no server running",
        "no sessions",
        "failed to connect to server",
    ]
    .iter()
    .any(|sign| lower.contains(sign))
        || lower.split(['\n', '\r']).any(|line| {
            line.find("error connecting to ")
                .is_some_and(|at| line[at..].contains("(no such file or directory)"))
        })
}

/// A session as it was listed.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedSession {
    pub session: TmuxSession,
    /// The tab the session was started for, while tmux remembers it.
    pub start_key: Option<String>,
}

/// What one reading of a host's tmux found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TmuxListing {
    pub installed: bool,
    pub version_text: Option<String>,
    pub version: Option<TmuxVersion>,
    /// The second the server started; absent when none runs.
    pub stamp: Option<String>,
    pub sessions: Vec<ListedSession>,
    pub problem: Option<String>,
}

fn text(value: &str) -> Option<String> {
    let trimmed = js::js_trim(value);
    (!trimmed.is_empty()).then(|| js::utf16_prefix(trimmed, 300).to_owned())
}

fn program_status(row: &Row<'_>) -> Option<ProgramStatus> {
    Some(ProgramStatus {
        state: text(row.get("pane_program_state"))?,
        kind: None,
        app: text(row.get("pane_program_name")),
        title: None,
        message: text(row.get("pane_program_message")),
        progress: None,
    })
}

fn numbered(value: &str, sigil: &str) -> bool {
    value
        .strip_prefix(sigil)
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Sessions, windows and panes from the lines of the list command: the second the server
/// started, where one runs, and its sessions.
pub fn parse_tmux_list(output: &str) -> (Option<String>, Vec<ListedSession>) {
    let mut sessions: Vec<ListedSession> = Vec::new();
    let mut session_at: HashMap<String, usize> = HashMap::new();
    // Where each window is among its session's windows.
    let mut window_at: HashMap<String, usize> = HashMap::new();
    let mut stamp: Option<String> = None;
    for line in output.split('\n') {
        let values: Vec<&str> = line.split('\t').collect();
        if values.len() != FIELDS.len() {
            continue;
        }
        let row = Row(values);
        let (start_time, session_id) = (row.get("start_time"), row.get("session_id"));
        let (window_id, pane_id) = (row.get("window_id"), row.get("pane_id"));
        if !numbered(start_time, "") || !numbered(session_id, "$") {
            continue;
        }
        if !numbered(window_id, "@") || !numbered(pane_id, "%") {
            continue;
        }
        stamp.get_or_insert_with(|| start_time.to_owned());
        let id = |own: &str| tmux_id(start_time, own);

        let session_index = match session_at.get(session_id) {
            Some(index) => *index,
            None => {
                let name = row.get("session_name");
                sessions.push(ListedSession {
                    session: TmuxSession {
                        id: id(session_id),
                        label: if name.is_empty() { session_id } else { name }.to_owned(),
                        server: Some(SessionServer::Tmux),
                        active_window: None,
                        windows: Vec::new(),
                    },
                    start_key: text(row.get(START_KEY_OPTION)),
                });
                session_at.insert(session_id.to_owned(), sessions.len() - 1);
                sessions.len() - 1
            }
        };
        let session = &mut sessions[session_index].session;

        // A window linked into two sessions is listed with each of them.
        let window_key = format!("{session_id}{window_id}");
        let window_index = match window_at.get(&window_key) {
            Some(index) => *index,
            None => {
                let name = row.get("window_name");
                let layout = parse_tmux_layout(row.get("window_layout"));
                let window = TmuxWindow {
                    id: id(window_id),
                    label: if name.is_empty() { "window" } else { name }.to_owned(),
                    // tmux names a window after its program until somebody names it.
                    named: (row.get("automatic-rename") == "0" && !name.is_empty()).then_some(true),
                    focused: None,
                    terminals: Vec::new(),
                    layout: to_session_layout(layout.as_ref(), &id),
                };
                if row.get("window_active") == "1" {
                    session.active_window = Some(window.id.clone());
                }
                session.windows.push(window);
                window_at.insert(window_key, session.windows.len() - 1);
                session.windows.len() - 1
            }
        };
        let window = &mut session.windows[window_index];

        // A pane kept after its program ended has nothing to attach to.
        if row.get("pane_dead") == "1" {
            continue;
        }
        let process = text(row.get("pane_current_command"));
        let title = text(row.get("pane_title"));
        let cols = js::number_from_text(row.get("pane_width"));
        let rows = js::number_from_text(row.get("pane_height"));
        let sized = cols > 0.0 && rows > 0.0;
        let terminal = TmuxPane {
            id: id(pane_id),
            label: process.clone().unwrap_or_else(|| "shell".to_owned()),
            named: None,
            // A pane is titled after its host until a program says otherwise.
            title: title.filter(|title| title != row.get("host") && title != row.get("host_short")),
            titled: None,
            process,
            cwd: text(row.get("pane_current_path")),
            columns: sized.then_some(cols as u32),
            rows: sized.then_some(rows as u32),
            status: program_status(&row),
        };
        if row.get("pane_active") == "1" {
            window.focused = Some(terminal.id.clone());
        }
        window.terminals.push(terminal);
    }
    for listed in &mut sessions {
        for window in &mut listed.session.windows {
            let Some(layout) = window.layout.take() else {
                continue;
            };
            // The layout names every pane; one that is not listed has no place in it.
            let panes: BTreeSet<&str> = window
                .terminals
                .iter()
                .map(|pane| pane.id.as_str())
                .collect();
            window.layout = prune_layout(layout, &panes);
        }
    }
    (stamp, sessions)
}

fn prune_layout(layout: SessionLayout, listed: &BTreeSet<&str>) -> Option<SessionLayout> {
    match layout {
        SessionLayout::Terminal { ref terminal } => {
            listed.contains(terminal.as_str()).then_some(layout)
        }
        SessionLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let first = prune_layout(*first, listed);
            let second = prune_layout(*second, listed);
            match (first, second) {
                (Some(first), Some(second)) => Some(SessionLayout::Split {
                    direction,
                    ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (first, second) => first.or(second),
            }
        }
    }
}

pub fn parse_tmux_listing(
    version: Option<&ProbeResult>,
    list: Option<&ProbeResult>,
) -> TmuxListing {
    let (
        Some(ProbeResult::Ran {
            stdout: said,
            stderr: said_aside,
            ..
        }),
        Some(ProbeResult::Ran {
            exit_code,
            stdout,
            stderr,
        }),
    ) = (version, list)
    else {
        return TmuxListing::default();
    };
    let parsed = parse_tmux_version(Some(&format!("{said}\n{said_aside}")));
    let known = TmuxListing {
        installed: true,
        version_text: parsed.text,
        version: parsed.version,
        ..TmuxListing::default()
    };
    if *exit_code != 0 {
        if no_server(&format!("{stderr}\n{stdout}")) {
            return known;
        }
        return TmuxListing {
            problem: Some(probe_failure(list).unwrap_or_else(|| "tmux did not answer".to_owned())),
            ..known
        };
    }
    let (stamp, sessions) = parse_tmux_list(stdout);
    TmuxListing {
        stamp,
        sessions,
        ..known
    }
}

/// Read a host's tmux: its version, and every pane of every session.
pub async fn read_tmux(run: &ProbeRun) -> Result<TmuxListing, String> {
    let results = run(vec![tmux_version_probe(), tmux_list_probe()]).await?;
    Ok(parse_tmux_listing(
        results.get(TMUX_VERSION_PROBE_ID),
        results.get(TMUX_LIST_PROBE_ID),
    ))
}

/// Why Muxus cannot attach to this host's tmux, when it cannot.
pub fn tmux_unsupported(listing: &TmuxListing) -> Option<String> {
    if tmux_at_least(
        listing.version,
        TMUX_MIN_VERSION.major,
        TMUX_MIN_VERSION.minor,
    ) {
        return None;
    }
    Some(
        format!(
            "tmux {} is older than Muxus attaches to; it needs tmux {}.{} or newer.",
            listing.version_text.as_deref().unwrap_or(""),
            TMUX_MIN_VERSION.major,
            TMUX_MIN_VERSION.minor
        )
        .replacen("  ", " ", 1),
    )
}

/// What the panel and the sidebar are told about a host's tmux.
pub fn tmux_reading(listing: &TmuxListing) -> TmuxReadingResponse {
    if !listing.installed {
        return TmuxReadingResponse::default();
    }
    TmuxReadingResponse {
        environment: Some(TmuxEnvironment {
            version: listing.version_text.clone(),
            sessions: listing
                .sessions
                .iter()
                .map(|listed| listed.session.clone())
                .collect(),
            unsupported: tmux_unsupported(listing),
        }),
        problem: listing.problem.clone(),
    }
}

// --- Acting ------------------------------------------------------------------

/// What a command that made something prints: where it is.
static MADE_FORMAT: LazyLock<String> =
    LazyLock::new(|| format_of(&["start_time", "session_id", "pane_id", "session_name"]));

/// The exit code of a command that was not run because tmux's server is not the one its
/// ids are from.
const STALE: i32 = 77;

/// Runs tmux without the `LC_ALL=C` commands are otherwise run under: the first command
/// starts the server, and every shell in it would inherit that.
fn plain() -> String {
    format!("{OWN_SERVER} LC_ALL; ")
}

/// Runs tmux only if its server is the one an id came from. tmux numbers its sessions from
/// zero again after a restart, so an id from before would name another session now, and
/// ending that one would be a mistake nobody made.
fn guarded() -> String {
    format!(
        "{}[ \"$(tmux display-message -p '#{{start_time}}' 2>/dev/null)\" = \"$1\" ] || exit {STALE}; shift; ",
        plain()
    )
}

fn tmux_probe<S: AsRef<str>>(id: &str, stamp: Option<&str>, setup: &str, args: &[S]) -> Probe {
    let command = format!(
        "{}{setup}exec tmux \"$@\"",
        if stamp.is_some() { guarded() } else { plain() }
    );
    let mut argv = vec!["sh".to_owned(), "-c".into(), command, "muxus".into()];
    argv.extend(stamp.map(str::to_owned));
    argv.push("-u".into());
    argv.extend(args.iter().map(|arg| arg.as_ref().to_owned()));
    Probe {
        id: id.to_owned(),
        argv,
    }
}

pub(crate) const GONE: &str =
    "That is no longer there: tmux on the host has been restarted since it was listed.";

fn failure(result: Option<&ProbeResult>) -> Option<String> {
    let not_installed = || Some("tmux is not installed on this host.".to_owned());
    match result {
        None | Some(ProbeResult::Missing) => not_installed(),
        Some(ProbeResult::Ran { exit_code: 0, .. }) => None,
        Some(ProbeResult::Ran {
            exit_code: STALE, ..
        }) => Some(GONE.to_owned()),
        Some(ProbeResult::Ran { exit_code: 127, .. }) => not_installed(),
        Some(_) => Some(probe_failure(result).unwrap_or_else(|| "tmux refused.".to_owned())),
    }
}

/// The terminal a command made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    pub session: String,
    pub block: String,
    pub name: String,
}

/// What a `-P -F` command printed: the terminal it made.
fn parse_made(output: &str) -> Option<Made> {
    let last = js::js_trim(output).split('\n').next_back().unwrap_or("");
    let mut fields = last.split('\t');
    let (stamp, session, pane) = (fields.next()?, fields.next()?, fields.next()?);
    if !numbered(stamp, "") || !numbered(session, "$") || !numbered(pane, "%") {
        return None;
    }
    Some(Made {
        session: tmux_id(stamp, session),
        block: tmux_id(stamp, pane),
        name: fields.next().unwrap_or("").to_owned(),
    })
}

/// What a shell that Muxus starts in tmux is told: that 24-bit color is drawn. A pane has
/// its environment from tmux's server, which was started from anywhere, and its `TERM` from
/// tmux, which names no more than 256 colors. Muxus shows what the pane itself prints, with
/// every color in it. tmux turns those colors into what its other clients can draw. `-e` is
/// taken by all three commands from tmux 3.2 on.
///
/// `COLORTERM` is what programs look at. The second variable is for one that holds back to
/// 256 colors inside any tmux all the same, since it cannot see whether more would get
/// through, and reads this to be told that they do.
const SHELL_ENVIRONMENT: [&str; 2] = ["COLORTERM=truecolor", "CLAUDE_CODE_TMUX_TRUECOLOR=1"];

fn shell_environment(version: Option<TmuxVersion>) -> Vec<String> {
    if !tmux_at_least(version, 3, 2) {
        return Vec::new();
    }
    SHELL_ENVIRONMENT
        .iter()
        .flat_map(|variable| ["-e".to_owned(), (*variable).to_owned()])
        .collect()
}

/// The native tmux control client also receives kitty graphics and OSC 8 links
/// (`PI_DEFAULTS` of `server/src/terminal-environment.ts`).
const PI_DEFAULTS: [(&str, &str); 2] = [("PI_IMAGE_PROTOCOL", "kitty"), ("PI_HYPERLINKS", "1")];

/// tmux owns TERM, TERM_PROGRAM and the pane identifiers. Advertise the graphics and links
/// the control client receives without hiding tmux. Respect the session and server
/// environments, then the invoking shell. All checks run on the host in the same request
/// as the creation.
fn pane_defaults(version: Option<TmuxVersion>, target: Option<&str>) -> String {
    if !tmux_at_least(version, 3, 2) {
        return String::new();
    }
    PI_DEFAULTS
        .iter()
        .map(|(name, value)| {
            let session = target.map_or_else(String::new, |target| {
                format!(
                    "tmux show-environment -t {} {name} >/dev/null 2>&1 || ",
                    shell_quote(target)
                )
            });
            let global = format!("tmux show-environment -g {name} >/dev/null 2>&1 || ");
            format!("{session}{global}set -- \"$@\" -e \"{name}=${{{name}-{value}}}\"; ")
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartSession {
    pub name: Option<String>,
    pub start_key: Option<String>,
    pub cols: Option<u32>,
    pub rows: Option<u32>,
    pub version: Option<TmuxVersion>,
}

async fn make(run: &ProbeRun, probe: Probe, unsaid: &str) -> Result<Made, String> {
    let id = probe.id.clone();
    let results = run(vec![probe]).await?;
    let result = results.get(&id);
    let problem = failure(result);
    let made = match result {
        Some(ProbeResult::Ran { stdout, .. }) => parse_made(stdout),
        _ => None,
    };
    match (problem, made) {
        (None, Some(made)) => Ok(made),
        (problem, _) => Err(problem.unwrap_or_else(|| unsaid.to_owned())),
    }
}

/// Start a session with one shell. tmux starts its server with it when none runs.
pub async fn start_tmux_session(run: &ProbeRun, options: StartSession) -> Result<Made, String> {
    let mut args: Vec<String> = ["new-session", "-d", "-P", "-F", MADE_FORMAT.as_str()]
        .map(str::to_owned)
        .to_vec();
    args.extend(shell_environment(options.version));
    if let (Some(cols), Some(rows)) = (options.cols, options.rows)
        && cols > 0
        && rows > 0
    {
        args.extend([
            "-x".to_owned(),
            cols.to_string(),
            "-y".into(),
            rows.to_string(),
        ]);
    }
    if let Some(name) = options.name.as_deref().filter(|name| !name.is_empty()) {
        args.extend(["-s".to_owned(), name.to_owned()]);
    }
    let probe = tmux_probe(
        "tmux-new-session",
        None,
        &pane_defaults(options.version, None),
        &args,
    );
    let made = make(run, probe, "tmux did not say which session it started.").await?;
    if let Some(start_key) = options.start_key.as_deref().filter(|key| !key.is_empty())
        && let Some(id) = split_tmux_id(&made.session)
    {
        run(vec![tmux_probe(
            "tmux-mark",
            None,
            "",
            &["set-option", "-t", &id.own, START_KEY_OPTION, start_key],
        )])
        .await?;
    }
    Ok(made)
}

/// A new window with one shell in a session.
pub async fn new_tmux_window(
    run: &ProbeRun,
    session: &str,
    version: Option<TmuxVersion>,
) -> Result<Made, String> {
    let id = split_tmux_id(session).ok_or("Not a tmux session.")?;
    // `-d`: the window other clients of the session look at stays the one they chose.
    let mut args: Vec<String> = ["new-window", "-d", "-P", "-F", MADE_FORMAT.as_str()]
        .map(str::to_owned)
        .to_vec();
    args.extend(shell_environment(version));
    args.extend(["-t".to_owned(), format!("{}:", id.own)]);
    let probe = tmux_probe(
        "tmux-new-window",
        Some(&id.stamp),
        &pane_defaults(version, Some(&id.own)),
        &args,
    );
    make(run, probe, "tmux did not say which window it made.").await
}

/// A new pane beside or below an existing one, in half of its space. tmux refuses when the
/// pane is too small to be halved.
pub async fn split_tmux_pane(
    run: &ProbeRun,
    block: &str,
    direction: SplitSide,
    version: Option<TmuxVersion>,
) -> Result<Made, String> {
    let id = split_tmux_id(block)
        .filter(|id| id.own.starts_with('%'))
        .ok_or("Not a tmux pane.")?;
    // `-d`: the pane other clients of the session type into stays the one they chose.
    let mut args: Vec<String> = ["split-window", "-d", "-P", "-F", MADE_FORMAT.as_str()]
        .map(str::to_owned)
        .to_vec();
    args.extend(shell_environment(version));
    args.push(
        match direction {
            SplitSide::Left | SplitSide::Right => "-h",
            SplitSide::Up | SplitSide::Down => "-v",
        }
        .to_owned(),
    );
    // `-b`: before the pane, which is to its left or above it.
    if matches!(direction, SplitSide::Left | SplitSide::Up) {
        args.push("-b".to_owned());
    }
    args.extend(["-t".to_owned(), id.own.clone()]);
    let probe = tmux_probe(
        "tmux-split",
        Some(&id.stamp),
        &pane_defaults(version, Some(&id.own)),
        &args,
    );
    make(run, probe, "tmux did not say which pane it made.").await
}

/// Carry out one action with the host's tmux, of the version it was listed as.
pub async fn run_tmux_action(
    run: &ProbeRun,
    action: &TmuxAction,
    version: Option<TmuxVersion>,
) -> TmuxActionResponse {
    match act(run, action, version).await {
        Ok(response) => response,
        Err(problem) => TmuxActionResponse::failed(problem),
    }
}

async fn act(
    run: &ProbeRun,
    action: &TmuxAction,
    version: Option<TmuxVersion>,
) -> Result<TmuxActionResponse, String> {
    let stamp = |id: &str| split_tmux_id(id).map(|parts| parts.stamp);
    let made = |made: Made, name: bool| {
        TmuxActionResponse::done(Some(TmuxMade {
            session: made.session,
            block: Some(made.block),
            name: Some(made.name).filter(|made| name && !made.is_empty()),
        }))
    };
    match action {
        TmuxAction::NewSession { name } => {
            let started = start_tmux_session(
                run,
                StartSession {
                    name: name.clone().filter(|name| !name.is_empty()),
                    version,
                    ..StartSession::default()
                },
            )
            .await?;
            Ok(made(started, true))
        }
        TmuxAction::NewWindow { session } => {
            Ok(made(new_tmux_window(run, session, version).await?, false))
        }
        TmuxAction::Split {
            session,
            block,
            direction,
        } => {
            // A pane of another server than the session's is not this session's pane.
            if stamp(session) != stamp(block) {
                return Ok(TmuxActionResponse::failed(GONE));
            }
            Ok(made(
                split_tmux_pane(run, block, *direction, version).await?,
                false,
            ))
        }
        TmuxAction::RenameSession { session, name } => {
            one(run, session, session, |own| {
                vec!["rename-session", "-t", own, "--", name]
            })
            .await
        }
        TmuxAction::RenameWindow {
            session,
            window,
            name,
        } => {
            one(run, session, window, |own| {
                if name.is_empty() {
                    vec!["set-option", "-w", "-t", own, "automatic-rename", "on"]
                } else {
                    vec!["rename-window", "-t", own, "--", name]
                }
            })
            .await
        }
        TmuxAction::CloseTerminal { session, block } => {
            one(run, session, block, |own| vec!["kill-pane", "-t", own]).await
        }
        TmuxAction::CloseWindow { session, window } => {
            one(run, session, window, |own| vec!["kill-window", "-t", own]).await
        }
        TmuxAction::EndSession { session } => {
            one(run, session, session, |own| vec!["kill-session", "-t", own]).await
        }
    }
}

/// One command on something of the session, run only while its server is the one that
/// named it.
async fn one<'a>(
    run: &ProbeRun,
    session: &str,
    target: &'a str,
    command: impl FnOnce(&'a str) -> Vec<&'a str>,
) -> Result<TmuxActionResponse, String> {
    let stamp = split_tmux_id(session).map(|parts| parts.stamp);
    let Some(sigil) = target.find(['$', '@', '%']) else {
        return Ok(TmuxActionResponse::failed(GONE));
    };
    let Some(id) = split_tmux_id(target).filter(|id| stamp.as_ref() == Some(&id.stamp)) else {
        return Ok(TmuxActionResponse::failed(GONE));
    };
    let probe = tmux_probe("tmux-act", Some(&id.stamp), "", &command(&target[sigil..]));
    let results = run(vec![probe]).await?;
    Ok(match failure(results.get("tmux-act")) {
        Some(problem) => TmuxActionResponse::failed(problem),
        None => TmuxActionResponse::done(None),
    })
}
