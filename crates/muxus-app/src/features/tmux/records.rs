//! What is remembered of a host's tmux between runs (the tmux half of
//! `client/src/state/rex-hosts.ts`): a session outlives every connection to its host, so it
//! is listed from what was last read, without connecting, and read again whenever the host
//! can be reached.
//!
//! The records live under `muxus-rex-hosts` (version 2) of the client state, one per host
//! on which Rex or tmux was found: `{ hosts: { [key]: record }, order, collapsed }`. A
//! record belongs to both servers, so only what tmux's half reads is typed here. The
//! sessions stay the JSON they were read as and everything else a record holds is kept
//! with it: writing a record back changes nothing of Rex's.

use muxus_core::tmux::{SessionServer, TmuxEnvironment, TmuxReadingResponse, TmuxSession};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The key of the client state the records are kept under, and the version of its shape.
pub const HOSTS_STORAGE_NAME: &str = "muxus-rex-hosts";
pub const HOSTS_STORAGE_VERSION: u32 = 2;

/// How exactly the time of a reading is kept while nothing else changes.
const SEEN_GRAIN_MS: i64 = 60_000;

/// A host's tmux: its version, and why tabs cannot attach to it when they cannot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TmuxInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
}

/// A host as the lists know it (`EnvironmentHost`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListedHost {
    pub key: String,
    pub label: String,
    /// Reached with the system's ssh, which lists sessions and attaches to none.
    pub system_open_ssh: bool,
    /// `profile` (how sessions on the host connect; absent for this computer), `wsl` (the
    /// distribution the host is) and `color`, as a record keeps them.
    pub rest: Map<String, Value>,
}

impl ListedHost {
    /// This computer.
    pub fn local() -> Self {
        Self {
            key: "local".into(),
            label: "This computer".into(),
            ..Self::default()
        }
    }

    /// A host sessions connect to with `profile`.
    pub fn remote(key: impl Into<String>, label: impl Into<String>, profile: Value) -> Self {
        let mut rest = Map::new();
        rest.insert("profile".into(), profile);
        Self {
            key: key.into(),
            label: label.into(),
            system_open_ssh: false,
            rest,
        }
    }

    pub fn is_remote(&self) -> bool {
        self.rest.contains_key("profile")
    }

    pub fn wsl(&self) -> Option<&str> {
        self.rest.get("wsl").and_then(Value::as_str)
    }

    pub fn color(&self) -> Option<&str> {
        self.rest.get("color").and_then(Value::as_str)
    }

    /// What follows a tab's title on a host that is not this computer (`hostSuffix`).
    pub fn suffix(&self) -> String {
        if self.is_remote() || self.wsl().is_some() {
            format!(" · {}", self.label)
        } else {
            String::new()
        }
    }

    /// Where the host is, in a sentence: `on build-01`, `in Ubuntu`, `on this computer`.
    pub fn whereabouts(&self) -> String {
        if self.is_remote() {
            format!("on {}", self.label)
        } else if self.wsl().is_some() {
            format!("in {}", self.label)
        } else {
            "on this computer".into()
        }
    }
}

/// A host on which something was found that keeps sessions running, with its sessions as
/// they were last read (`RexHostRecord`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TmuxHostRecord {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_open_ssh: Option<bool>,
    /// Whether the person's Rex server was running at the last reading.
    #[serde(default)]
    pub running: bool,
    /// What was found on the host that keeps sessions. Absent: Rex alone, which is what a
    /// record from before tmux was read says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servers: Option<Vec<SessionServer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux: Option<TmuxInfo>,
    /// The sessions of every server found, each saying which one keeps it.
    pub sessions: Vec<Value>,
    /// The ids of its sessions in the order the person arranged them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_order: Option<Vec<String>>,
    /// When the sessions were last read, in milliseconds since the epoch.
    #[serde(default)]
    pub seen_at: i64,
    /// Taken out of the sidebar by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Watch this host's sessions even when no terminal is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_sessions: Option<bool>,
    /// The host's login asks for something only a person can give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<bool>,
    /// `profile`, `wsl`, `color` and Rex's `version`.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

fn server_of(session: &Value) -> SessionServer {
    match session.get("server").and_then(Value::as_str) {
        Some("tmux") => SessionServer::Tmux,
        _ => SessionServer::Rex,
    }
}

impl TmuxHostRecord {
    /// The host the record stands for, to connect to it or read it (`rexRecordHost`).
    pub fn host(&self) -> ListedHost {
        let mut rest = self.rest.clone();
        rest.remove("version");
        ListedHost {
            key: self.key.clone(),
            label: self.label.clone(),
            system_open_ssh: self.system_open_ssh == Some(true),
            rest,
        }
    }

    /// The sessions tmux keeps, in the order the host's row lists them: the person's own
    /// where they arranged them, then the ones that arrived since (`orderRexSessions`).
    pub fn tmux_sessions(&self) -> Vec<TmuxSession> {
        let listed: Vec<TmuxSession> = self
            .sessions
            .iter()
            .filter(|session| server_of(session) == SessionServer::Tmux)
            .filter_map(|session| serde_json::from_value(session.clone()).ok())
            .collect();
        order_sessions(listed, self.session_order.as_deref(), |session| &session.id)
    }

    /// Whether the person asked for the host's sessions to be watched while no terminal is
    /// open (`monitorSessions`).
    pub fn monitors(&self) -> bool {
        self.monitor_sessions == Some(true)
    }

    /// The record with watching turned on or off; nothing when it already is
    /// (`setMonitoring`).
    pub fn with_monitoring(&self, enabled: bool) -> Option<Self> {
        if self.monitor_sessions.unwrap_or(false) == enabled {
            return None;
        }
        Some(Self {
            monitor_sessions: enabled.then_some(true),
            ..self.clone()
        })
    }
}

/// A host's sessions in the order its row lists them (`orderRexSessions`).
pub fn order_sessions<S>(
    sessions: Vec<S>,
    order: Option<&[String]>,
    id: impl Fn(&S) -> &str,
) -> Vec<S> {
    let Some(order) = order.filter(|order| !order.is_empty()) else {
        return sessions;
    };
    let mut ranked: Vec<(usize, S)> = sessions
        .into_iter()
        .enumerate()
        .map(|(index, session)| {
            let at = order
                .iter()
                .position(|known| known == id(&session))
                .unwrap_or(order.len() + index);
            (at, session)
        })
        .collect();
    ranked.sort_by_key(|(at, _)| *at);
    ranked.into_iter().map(|(_, session)| session).collect()
}

/// Whether a server was found on a host (`recordHasServer`).
pub fn record_has_server(record: Option<&TmuxHostRecord>, server: SessionServer) -> bool {
    record.is_some_and(|record| match &record.servers {
        Some(servers) => servers.contains(&server),
        None => server == SessionServer::Rex,
    })
}

/// Whether a host belongs in the lists of what hosts keep running: Rex was found on it, or
/// its tmux has a session. tmux is installed nearly everywhere, and a host on which it
/// keeps nothing has nothing to list (`recordKeepsSessions`).
pub fn record_keeps_sessions(record: Option<&TmuxHostRecord>) -> bool {
    record.is_some_and(|record| {
        record_has_server(Some(record), SessionServer::Rex) || !record.sessions.is_empty()
    })
}

/// Whether the lists show a host: it has something to list, and was not taken out of them
/// by hand (`recordListed`).
pub fn record_listed(record: Option<&TmuxHostRecord>) -> bool {
    record.is_some_and(|record| record.hidden != Some(true)) && record_keeps_sessions(record)
}

/// Whether a host's tmux is something its row lists: one that keeps no session is nothing
/// a host runs (the tmux case of `listableEnvironments`).
pub fn tmux_listable(environment: &TmuxEnvironment) -> bool {
    !environment.sessions.is_empty()
}

/// What keeps a host's sessions, in words: `Rex`, `tmux`, or both. tmux is only named
/// where it keeps something or is all there is (`keptServersLabel`).
pub fn kept_servers_label(record: Option<&TmuxHostRecord>) -> &'static str {
    let rex = record.is_none() || record_has_server(record, SessionServer::Rex);
    let tmux = record.is_some_and(|record| {
        record_has_server(Some(record), SessionServer::Tmux)
            && (!rex
                || record
                    .sessions
                    .iter()
                    .any(|session| server_of(session) == SessionServer::Tmux))
    });
    match (rex, tmux) {
        (true, true) => "Rex and tmux",
        (_, true) => "tmux",
        _ => "Rex",
    }
}

/// The servers a new terminal on a host can be a session of: those found there that tabs
/// can attach to. A tmux older than control mode needs, and a host reached with the
/// system's ssh, are listed and not attached to (`sessionServersOf`).
pub fn session_servers_of(record: Option<&TmuxHostRecord>) -> Vec<SessionServer> {
    let Some(record) = record.filter(|record| record.hidden != Some(true)) else {
        return Vec::new();
    };
    let mut servers = Vec::new();
    if record_has_server(Some(record), SessionServer::Rex) {
        servers.push(SessionServer::Rex);
    }
    let unsupported = record.tmux.as_ref().is_some_and(|tmux| {
        tmux.unsupported
            .as_deref()
            .is_some_and(|why| !why.is_empty())
    });
    if record_has_server(Some(record), SessionServer::Tmux)
        && !unsupported
        && record.system_open_ssh != Some(true)
    {
        servers.push(SessionServer::Tmux);
    }
    servers
}

/// Those of a host's servers that can take a new session now. tmux starts with its first
/// session. A Rex server that is known not to run starts nothing (`startableServersOf`).
/// `live`: the host's sessions are read over a connection that is up.
pub fn startable_servers_of(record: Option<&TmuxHostRecord>, live: bool) -> Vec<SessionServer> {
    session_servers_of(record)
        .into_iter()
        .filter(|server| {
            *server == SessionServer::Tmux || record.is_some_and(|record| record.running) || !live
        })
        .collect()
}

/// The server a new terminal on a host's row is a session of, or nothing for an ordinary
/// terminal: where new terminals are set to be (`newTerminals` of the preferences, when it
/// names a server), and that server was found on the host (`newTerminalsServer`).
pub fn new_terminals_server(
    record: Option<&TmuxHostRecord>,
    wanted: Option<SessionServer>,
) -> Option<SessionServer> {
    wanted.filter(|wanted| session_servers_of(record).contains(wanted))
}

/// Whether the sidebar lists a host's sessions and is to keep them current: the person
/// opted in for the host, or for every host (`rexStayConnected`) (`keepsRexCurrent`).
pub fn keeps_current(record: Option<&TmuxHostRecord>, stay_connected: bool) -> bool {
    let Some(record) = record else {
        return false;
    };
    if record.system_open_ssh == Some(true) || !record_listed(Some(record)) {
        return false;
    }
    record.monitors() || stay_connected
}

/// What a reading found of a host's tmux. One that is `Unread` could not be asked just
/// now, and what was known of it stays (`KeptFound.tmux`).
#[derive(Debug, Clone, PartialEq)]
pub enum TmuxFound {
    Absent,
    Unread,
    Found(TmuxEnvironment),
}

/// What a reading says of a host's tmux, and the problem to show beside the host
/// (`refreshRex`).
pub fn found_of(reading: &TmuxReadingResponse) -> (TmuxFound, Option<String>) {
    match (&reading.problem, &reading.environment) {
        (Some(problem), _) => (TmuxFound::Unread, Some(format!("tmux: {problem}"))),
        (None, Some(environment)) => (TmuxFound::Found(environment.clone()), None),
        (None, None) => (TmuxFound::Absent, None),
    }
}

/// How a record stands after a reading.
#[derive(Debug, Clone, PartialEq)]
pub enum Remembered {
    /// The reading says what was known, and was taken within the minute: nothing to write.
    Unchanged,
    /// No server is left on the host: its record goes.
    Forgotten,
    Record(Box<TmuxHostRecord>),
}

/// A host's record after its tmux was read (`recordAfter` and `remember`, with Rex's half
/// as it was: this reading did not ask Rex). The store's own rules, the order hosts were
/// found in and the 200 hosts it keeps, are applied where the record is written.
pub fn remember_tmux(
    host: &ListedHost,
    previous: Option<&TmuxHostRecord>,
    found: &TmuxFound,
    now: i64,
) -> Remembered {
    let rex_known = record_has_server(previous, SessionServer::Rex);
    let tmux_known = match found {
        TmuxFound::Unread => record_has_server(previous, SessionServer::Tmux),
        TmuxFound::Found(_) => true,
        TmuxFound::Absent => false,
    };
    if !rex_known && !tmux_known {
        return Remembered::Forgotten;
    }
    let before = |server: SessionServer| -> Vec<Value> {
        previous
            .map(|record| {
                record
                    .sessions
                    .iter()
                    .filter(|session| server_of(session) == server)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    };
    let tmux = match found {
        TmuxFound::Found(environment) => Some(TmuxInfo {
            version: environment.version.clone().filter(|v| !v.is_empty()),
            unsupported: environment.unsupported.clone().filter(|v| !v.is_empty()),
        }),
        _ if tmux_known => previous.and_then(|record| record.tmux.clone()),
        _ => None,
    };
    let mut sessions = if rex_known {
        before(SessionServer::Rex)
    } else {
        Vec::new()
    };
    match found {
        TmuxFound::Found(environment) => sessions.extend(
            environment
                .sessions
                .iter()
                .filter_map(|session| serde_json::to_value(session).ok()),
        ),
        _ if tmux_known => sessions.extend(before(SessionServer::Tmux)),
        _ => {}
    }
    let mut rest = host.rest.clone();
    if rex_known && let Some(version) = previous.and_then(|record| record.rest.get("version")) {
        rest.insert("version".into(), version.clone());
    }
    let mut record = TmuxHostRecord {
        key: host.key.clone(),
        label: host.label.clone(),
        system_open_ssh: host.system_open_ssh.then_some(true),
        running: rex_known && previous.is_some_and(|record| record.running),
        // Only said where it is not Rex alone, so a host that has just Rex reads as it always did.
        servers: tmux_known.then(|| {
            let mut servers = Vec::new();
            if rex_known {
                servers.push(SessionServer::Rex);
            }
            servers.push(SessionServer::Tmux);
            servers
        }),
        tmux,
        session_order: kept_session_order(
            previous.and_then(|record| record.session_order.as_deref()),
            &sessions,
        ),
        sessions,
        seen_at: previous.map_or(0, |record| record.seen_at),
        hidden: previous
            .and_then(|record| record.hidden)
            .filter(|hidden| *hidden),
        monitor_sessions: previous
            .and_then(|record| record.monitor_sessions)
            .filter(|monitors| *monitors),
        asks: previous.and_then(|record| record.asks).filter(|asks| *asks),
        rest,
    };
    // Polling reads the same thing most of the time: only a change is a new state, apart
    // from the time of the reading, which is kept to the minute.
    if let Some(previous) = previous
        && *previous == record
        && now - previous.seen_at < SEEN_GRAIN_MS
    {
        return Remembered::Unchanged;
    }
    record.seen_at = now;
    Remembered::Record(Box::new(record))
}

/// What is kept of an arrangement once the server has been read again: the sessions still
/// there (`keptSessionOrder`).
fn kept_session_order(order: Option<&[String]>, sessions: &[Value]) -> Option<Vec<String>> {
    let order = order?;
    // A reading without sessions is a server that stopped, which may bring them back.
    if sessions.is_empty() {
        return Some(order.to_vec());
    }
    let kept: Vec<String> = order
        .iter()
        .filter(|id| {
            sessions
                .iter()
                .any(|session| session.get("id").and_then(Value::as_str) == Some(id.as_str()))
        })
        .cloned()
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// Why a host the person asked for is not in the list, when it was read and nothing on it
/// keeps a session (`readNewHost`).
pub fn nothing_listed(host: &ListedHost, record: Option<&TmuxHostRecord>) -> String {
    let at = host.whereabouts();
    if record_has_server(record, SessionServer::Tmux) {
        format!("tmux keeps no session {at}, and Rex is not installed there.")
    } else {
        format!("Neither Rex nor tmux is installed {at}.")
    }
}
