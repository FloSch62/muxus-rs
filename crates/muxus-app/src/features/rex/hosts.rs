//! The hosts Rex or tmux was found on and their sessions, kept between runs (port of
//! `client/src/state/rex-hosts.ts`).
//!
//! Such a session outlives every connection to its host, so it belongs in the sidebar whether
//! or not anything is connected: it is listed from here, and read again whenever the host can
//! be reached.
//!
//! The store is plain data. Every change says whether it changed anything, and whoever holds
//! the store writes [`RexHosts::stored`] to the client state under [`HOSTS_STORAGE_NAME`]
//! after a change, as the persisted zustand store does on every `set`: the item holds
//! `{ "state": { hosts, order, collapsed }, "version": 2 }`. This module is the one owner
//! of that item; a record holds what both servers said, Rex's half and tmux's.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use muxus_core::environments::{EnvironmentProblem, EnvironmentProvider, HostEnvironment};
use muxus_core::protocol::SshProfile;
use muxus_core::rex::{RexEnvironment, RexSession, SessionServer};
use muxus_core::tmux::TmuxEnvironment;
use muxus_session::{ApiResult, Backend};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::features::environments::model::EnvironmentHost;

/// The key of the client state the hosts are kept under, and the version of its shape.
pub const HOSTS_STORAGE_NAME: &str = "muxus-rex-hosts";
pub const HOSTS_STORAGE_VERSION: u32 = 2;

/// How many hosts are remembered: each costs a line of state, not a connection.
pub const MAX_HOSTS: usize = 200;
/// How many folded groups are remembered.
pub const MAX_COLLAPSED: usize = 500;
/// How exactly the time of a reading is kept while nothing else changes.
pub const SEEN_GRAIN_MS: i64 = 60_000;

/// A host's tmux: its version, and why tabs cannot attach to it when they cannot.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RexHostTmux {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
}

/// A host on which something was found that keeps sessions running, with its sessions as
/// they were last read.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RexHostRecord {
    pub key: String,
    pub label: String,
    /// How sessions on the host connect; absent for this computer and for a WSL distribution.
    #[serde(
        default,
        with = "stored_profile",
        skip_serializing_if = "Option::is_none"
    )]
    pub profile: Option<SshProfile>,
    /// The WSL distribution the host is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wsl: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// It connects with the computer's `ssh` program: its sessions are listed, and no tab
    /// attaches to them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_open_ssh: Option<bool>,
    /// The version of the host's Rex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Whether the person's Rex server was running at the last reading.
    #[serde(default)]
    pub running: bool,
    /// What was found on the host that keeps sessions. Absent: Rex alone, which is what a
    /// record from before tmux was read says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servers: Option<Vec<SessionServer>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tmux: Option<RexHostTmux>,
    /// The sessions of every server found, each saying which one keeps it.
    pub sessions: Vec<RexSession>,
    /// When the sessions were last read, in milliseconds since the epoch.
    #[serde(default)]
    pub seen_at: i64,
    /// Watch this host's sessions even when no terminal is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor_sessions: Option<bool>,
    /// Taken out of the sidebar by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// The host's login asks for something only a person can give.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asks: Option<bool>,
    /// The ids of its sessions in the order the person arranged them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_order: Option<Vec<String>>,
}

/// A record keeps the profile as a session profile is written, with its `kind`.
mod stored_profile {
    use muxus_core::protocol::SshProfile;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "lowercase")]
    enum Written<'a> {
        Ssh(&'a SshProfile),
    }

    #[derive(Deserialize)]
    #[serde(tag = "kind", rename_all = "lowercase")]
    enum Read {
        Ssh(SshProfile),
    }

    pub fn serialize<S: Serializer>(
        profile: &Option<SshProfile>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        profile.as_ref().map(Written::Ssh).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<SshProfile>, D::Error> {
        let read = Option::<Read>::deserialize(deserializer)?;
        Ok(read.map(|Read::Ssh(profile)| profile))
    }
}

/// How current a host's sessions are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RexLinkState {
    /// A connection is open and the sessions are read over it.
    #[default]
    Live,
    /// A connection is being made.
    Connecting,
    /// Nothing is connected: the sessions are the ones last seen.
    Offline,
}

/// Why a host is not connected, where that is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexLinkReason {
    /// The host asks for something only a person can give.
    Login,
    /// The host did not answer.
    Unreachable,
}

/// A host's connection as far as its sessions go, for this run only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RexLink {
    pub state: RexLinkState,
    pub reason: Option<RexLinkReason>,
    /// What went wrong, in the host's or the connection's own words.
    pub problem: Option<String>,
}

impl RexLink {
    pub fn new(state: RexLinkState) -> Self {
        Self {
            state,
            ..Self::default()
        }
    }
}

/// What a reading says of one server.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Found<T> {
    /// The server is not there.
    #[default]
    Absent,
    /// It could not be asked just now, and what was known of it stays.
    Unread,
    Read(T),
}

impl<T> Found<T> {
    fn read(&self) -> Option<&T> {
        match self {
            Found::Read(read) => Some(read),
            Found::Absent | Found::Unread => None,
        }
    }

    /// Whether the server is on the host after this reading, given what was known before.
    fn known(&self, before: bool) -> bool {
        match self {
            Found::Absent => false,
            Found::Unread => before,
            Found::Read(_) => true,
        }
    }
}

/// What a reading found on a host. A server that is absent is not there; one that is unread
/// could not be asked just now, and what was known of it stays.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeptFound {
    pub rex: Found<RexEnvironment>,
    pub tmux: Found<TmuxEnvironment>,
}

impl KeptFound {
    /// What a reading of everything a host runs said of its session servers (the end of
    /// `readHost` in `client/src/environments.ts`): a server that is listed was read, one
    /// the reading had trouble with keeps what was known of it, and any other is not there.
    pub fn of_reading(environments: &[HostEnvironment], problems: &[EnvironmentProblem]) -> Self {
        let unread = |provider: EnvironmentProvider| {
            problems.iter().any(|problem| problem.provider == provider)
        };
        let rex = environments
            .iter()
            .find_map(|environment| match environment {
                HostEnvironment::Rex(rex) => Some(rex),
                _ => None,
            });
        let tmux = environments
            .iter()
            .find_map(|environment| match environment {
                HostEnvironment::Tmux(tmux) => Some(tmux),
                _ => None,
            });
        Self {
            rex: match rex {
                Some(rex) => Found::Read(rex.clone()),
                None if unread(EnvironmentProvider::Rex) => Found::Unread,
                None => Found::Absent,
            },
            tmux: match tmux {
                _ if unread(EnvironmentProvider::Tmux) => Found::Unread,
                Some(tmux) => Found::Read(tmux.clone()),
                None => Found::Absent,
            },
        }
    }
}

/// Where a session is put beside another of its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceEdge {
    Before,
    After,
}

/// Whether a server was found on a host.
pub fn record_has_server(record: Option<&RexHostRecord>, server: SessionServer) -> bool {
    record.is_some_and(|record| match &record.servers {
        Some(servers) => servers.contains(&server),
        None => server == SessionServer::Rex,
    })
}

/// Whether a host belongs in the lists of what hosts keep running: Rex was found on it, or
/// its tmux has a session. tmux is installed nearly everywhere, and a host on which it keeps
/// nothing has nothing to list.
pub fn record_keeps_sessions(record: Option<&RexHostRecord>) -> bool {
    record.is_some_and(|record| {
        record_has_server(Some(record), SessionServer::Rex) || !record.sessions.is_empty()
    })
}

/// Whether the lists show a host: it has something to list, and was not taken out of them by
/// hand.
pub fn record_listed(record: Option<&RexHostRecord>) -> bool {
    record.is_some_and(|record| record.hidden != Some(true) && record_keeps_sessions(Some(record)))
}

fn said(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.is_empty())
}

/// A host's record after a reading, or nothing when no server is left on it.
fn record_after(
    host: &EnvironmentHost,
    previous: Option<&RexHostRecord>,
    found: &KeptFound,
) -> Option<RexHostRecord> {
    let rex_known = found
        .rex
        .known(record_has_server(previous, SessionServer::Rex));
    let tmux_known = found
        .tmux
        .known(record_has_server(previous, SessionServer::Tmux));
    if !rex_known && !tmux_known {
        return None;
    }
    let before = |server: SessionServer| {
        previous
            .map(|previous| {
                previous
                    .sessions
                    .iter()
                    .filter(|session| session.server() == server)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    let rex = found.rex.read();
    let tmux = found.tmux.read();
    let version = match rex {
        Some(rex) => said(&rex.version),
        None if rex_known => previous.and_then(|previous| said(&previous.version)),
        None => None,
    };
    let tmux_info = match tmux {
        Some(tmux) => Some(RexHostTmux {
            version: said(&tmux.version),
            unsupported: said(&tmux.unsupported),
        }),
        None if tmux_known => previous.and_then(|previous| previous.tmux.clone()),
        None => None,
    };
    let mut sessions = match rex {
        Some(rex) => rex.sessions.clone(),
        None if rex_known => before(SessionServer::Rex),
        None => Vec::new(),
    };
    sessions.extend(match tmux {
        Some(tmux) => tmux.sessions.clone(),
        None if tmux_known => before(SessionServer::Tmux),
        None => Vec::new(),
    });
    Some(RexHostRecord {
        key: host.key.clone(),
        label: host.label.clone(),
        profile: host.profile.clone(),
        wsl: said(&host.wsl),
        color: said(&host.color),
        system_open_ssh: host.uses_system_open_ssh().then_some(true),
        version,
        running: match rex {
            Some(rex) => rex.running,
            None => rex_known && previous.is_some_and(|previous| previous.running),
        },
        // Only said where it is not Rex alone, so a host that has just Rex reads as it always
        // did.
        servers: tmux_known.then(|| {
            rex_known
                .then_some(SessionServer::Rex)
                .into_iter()
                .chain([SessionServer::Tmux])
                .collect()
        }),
        tmux: tmux_info,
        sessions,
        seen_at: previous.map_or(0, |previous| previous.seen_at),
        monitor_sessions: previous
            .is_some_and(|previous| previous.monitor_sessions == Some(true))
            .then_some(true),
        hidden: previous
            .is_some_and(|previous| previous.hidden == Some(true))
            .then_some(true),
        asks: previous
            .is_some_and(|previous| previous.asks == Some(true))
            .then_some(true),
        session_order: None,
    })
}

/// The hosts let go when there are more than are kept: those that list nothing first, the
/// ones found longest ago before the others.
fn overflow(order: &[String], hosts: &IndexMap<String, RexHostRecord>) -> Vec<String> {
    let excess = order.len().saturating_sub(MAX_HOSTS);
    if excess == 0 {
        return Vec::new();
    }
    let mut gone: Vec<String> = order
        .iter()
        .filter(|key| {
            hosts
                .get(*key)
                .is_some_and(|record| !record_keeps_sessions(Some(record)))
        })
        .take(excess)
        .cloned()
        .collect();
    let rest: Vec<String> = order
        .iter()
        .filter(|key| !gone.contains(key))
        .take(excess - gone.len())
        .cloned()
        .collect();
    gone.extend(rest);
    gone
}

/// A host's sessions in the order its row lists them: the person's own where they arranged
/// them, and the sessions that arrived since after those, as the server lists them.
pub fn order_rex_sessions<'a>(
    sessions: &'a [RexSession],
    order: Option<&[String]>,
) -> Vec<&'a RexSession> {
    let order = order.unwrap_or_default();
    if order.is_empty() {
        return sessions.iter().collect();
    }
    let rank: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut placed: Vec<(usize, &RexSession)> = sessions
        .iter()
        .enumerate()
        .map(|(index, session)| {
            let at = rank
                .get(session.id.as_str())
                .copied()
                .unwrap_or(order.len() + index);
            (at, session)
        })
        .collect();
    placed.sort_by_key(|(at, _)| *at);
    placed.into_iter().map(|(_, session)| session).collect()
}

/// What is kept of an arrangement once the server has been read again: the sessions still
/// there.
fn kept_session_order(order: Option<&[String]>, sessions: &[RexSession]) -> Option<Vec<String>> {
    let order = order?;
    // A reading without sessions is a server that stopped, which may bring them back.
    if sessions.is_empty() {
        return Some(order.to_vec());
    }
    let present: HashSet<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    let kept: Vec<String> = order
        .iter()
        .filter(|id| present.contains(id.as_str()))
        .cloned()
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// What taking over the stored hosts came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rehydrated {
    /// The hosts, their order or the folded groups are no longer what they were.
    pub changed: bool,
    /// What was stored had another version's shape: the store is to be written again, as the
    /// persisted store writes itself after a migration.
    pub migrated: bool,
}

/// The hosts Rex or tmux was found on and their sessions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RexHosts {
    /// The hosts by key, in the order they were added.
    pub hosts: IndexMap<String, RexHostRecord>,
    /// Their keys, in the order they were first found.
    pub order: Vec<String>,
    /// The groups the person folded: host keys, and the sessions and windows beneath them.
    pub collapsed: Vec<String>,
    /// Per host, for this run only.
    pub links: HashMap<String, RexLink>,
}

/// The part of the store that is kept, as it is written.
#[derive(Serialize)]
struct StoredState<'a> {
    #[serde(serialize_with = "write_hosts")]
    hosts: &'a IndexMap<String, RexHostRecord>,
    order: &'a [String],
    collapsed: &'a [String],
}

fn write_hosts<S: serde::Serializer>(
    hosts: &&IndexMap<String, RexHostRecord>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_map(hosts.iter())
}

#[derive(Serialize)]
struct StoredItem<'a> {
    state: StoredState<'a>,
    version: u32,
}

impl RexHosts {
    /// A state without a host.
    fn without(&mut self, key: &str) -> bool {
        if self.hosts.shift_remove(key).is_none() {
            return false;
        }
        self.links.remove(key);
        self.order.retain(|candidate| candidate != key);
        self.collapsed.retain(|candidate| candidate != key);
        true
    }

    /// Keep what a host's servers said, read at `now` (milliseconds since the epoch). A host
    /// on which neither was found is forgotten.
    pub fn remember(&mut self, host: &EnvironmentHost, found: &KeptFound, now: i64) -> bool {
        let previous = self.hosts.get(&host.key);
        let Some(mut record) = record_after(host, previous, found) else {
            return self.without(&host.key);
        };
        record.session_order = kept_session_order(
            previous.and_then(|previous| previous.session_order.as_deref()),
            &record.sessions,
        );
        // Polling reads the same thing most of the time: only a change is a new state, apart
        // from the time of the reading, which is kept to the minute.
        if let Some(previous) = previous
            && *previous == record
            && now - previous.seen_at < SEEN_GRAIN_MS
        {
            return false;
        }
        record.seen_at = now;
        if previous.is_none() {
            self.order.push(host.key.clone());
        }
        self.hosts.insert(host.key.clone(), record);
        let dropped: Vec<String> = overflow(&self.order, &self.hosts)
            .into_iter()
            .filter(|key| *key != host.key)
            .collect();
        if !dropped.is_empty() {
            for key in &dropped {
                self.hosts.shift_remove(key);
            }
            self.order.retain(|key| !dropped.contains(key));
        }
        true
    }

    /// Nothing keeps sessions on the host any more, or the host itself is gone.
    pub fn forget(&mut self, key: &str) -> bool {
        self.without(key)
    }

    /// A host that was only typed has been saved: what was read of it goes on under the saved
    /// host, which is read again from there on.
    pub fn adopt(&mut self, from: &str, host: &EnvironmentHost) -> bool {
        if from == host.key {
            return false;
        }
        let Some(record) = self.hosts.shift_remove(from) else {
            return false;
        };
        self.links.remove(from);
        self.collapsed.retain(|candidate| candidate != from);
        // The saved host has been read itself already: that reading is the one to keep.
        if self.hosts.contains_key(&host.key) {
            self.order.retain(|candidate| candidate != from);
            return true;
        }
        let moved = RexHostRecord {
            key: host.key.clone(),
            label: host.label.clone(),
            profile: host.profile.clone(),
            wsl: None,
            color: said(&host.color),
            system_open_ssh: host.uses_system_open_ssh().then_some(true),
            version: said(&record.version),
            running: record.running,
            servers: record.servers,
            tmux: record.tmux,
            sessions: record.sessions,
            seen_at: record.seen_at,
            monitor_sessions: (record.monitor_sessions == Some(true)).then_some(true),
            hidden: None,
            asks: (record.asks == Some(true)).then_some(true),
            session_order: record.session_order,
        };
        self.hosts.insert(host.key.clone(), moved);
        for candidate in &mut self.order {
            if candidate == from {
                candidate.clone_from(&host.key);
            }
        }
        true
    }

    fn set_flag(
        &mut self,
        key: &str,
        on: bool,
        flag: impl Fn(&mut RexHostRecord) -> &mut Option<bool>,
    ) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        let flag = flag(record);
        if (*flag == Some(true)) == on {
            return false;
        }
        *flag = on.then_some(true);
        true
    }

    /// Take a host out of the sidebar, or put it back.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) -> bool {
        self.set_flag(key, hidden, |record| &mut record.hidden)
    }

    /// Watch a host's sessions even when no terminal is open, or stop doing so.
    pub fn set_monitoring(&mut self, key: &str, enabled: bool) -> bool {
        self.set_flag(key, enabled, |record| &mut record.monitor_sessions)
    }

    /// Whether the host's login asks for something only a person can give.
    pub fn set_asks(&mut self, key: &str, asks: bool) -> bool {
        self.set_flag(key, asks, |record| &mut record.asks)
    }

    /// Fold or unfold a group of the lists.
    pub fn set_collapsed(&mut self, key: &str, collapsed: bool) -> bool {
        if self.collapsed.iter().any(|candidate| candidate == key) == collapsed {
            return false;
        }
        if collapsed {
            self.collapsed.push(key.to_owned());
            let excess = self.collapsed.len().saturating_sub(MAX_COLLAPSED);
            self.collapsed.drain(..excess);
        } else {
            self.collapsed.retain(|candidate| candidate != key);
        }
        true
    }

    /// How current a host's sessions are in this run. Links are not stored.
    pub fn set_link(&mut self, key: &str, link: RexLink) -> bool {
        if self.links.get(key) == Some(&link) {
            return false;
        }
        self.links.insert(key.to_owned(), link);
        true
    }

    /// The host itself stopped at `now`, as a WSL distribution does: nothing it kept running
    /// is left. What was found on it stays known, so that a session can be started there
    /// again.
    pub fn stopped(&mut self, key: &str, now: i64) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        if record.sessions.is_empty() && !record.running {
            return false;
        }
        record.running = false;
        record.sessions.clear();
        record.seen_at = now;
        true
    }

    /// Move one of a host's sessions to sit before or after another of them.
    pub fn place_session(
        &mut self,
        key: &str,
        session: &str,
        target: &str,
        edge: PlaceEdge,
    ) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        if session == target {
            return false;
        }
        let before: Vec<String> =
            order_rex_sessions(&record.sessions, record.session_order.as_deref())
                .into_iter()
                .map(|entry| entry.id.clone())
                .collect();
        if !before.iter().any(|id| id == session) || !before.iter().any(|id| id == target) {
            return false;
        }
        let mut after: Vec<String> = before.iter().filter(|id| *id != session).cloned().collect();
        let Some(at) = after.iter().position(|id| id == target) else {
            return false;
        };
        after.insert(
            at + usize::from(edge == PlaceEdge::After),
            session.to_owned(),
        );
        if before == after {
            return false;
        }
        record.session_order = Some(after);
        true
    }

    /// What is written under [`HOSTS_STORAGE_NAME`]: the hosts, their order and the folded
    /// groups, as the persisted store wraps them. Links are of this run and stay out.
    pub fn stored(&self) -> String {
        serde_json::to_string(&StoredItem {
            state: StoredState {
                hosts: &self.hosts,
                order: &self.order,
                collapsed: &self.collapsed,
            },
            version: HOSTS_STORAGE_VERSION,
        })
        .unwrap_or_default()
    }

    /// The store as it starts, from what is kept under [`HOSTS_STORAGE_NAME`].
    pub fn from_stored(stored: Option<&str>) -> Self {
        let mut hosts = Self::default();
        hosts.rehydrate(stored);
        hosts
    }

    /// Take over what is stored: at the start, and whenever another window wrote it (a host
    /// added or removed there, a group folded, a fresher reading). Each window keeps the
    /// connections it holds itself (`links`), which the stored list does not carry. Nothing
    /// is saved by this, so nothing echoes.
    ///
    /// No item is an empty list. Text that is no JSON leaves the store as it is.
    pub fn rehydrate(&mut self, stored: Option<&str>) -> Rehydrated {
        let item = match stored {
            None => Value::Null,
            Some(text) => match serde_json::from_str::<Value>(text) {
                Ok(item) => item,
                Err(_) => return Rehydrated::default(),
            },
        };
        let (state, migrated) = match item {
            Value::Object(mut item) => {
                let state = item.remove("state").unwrap_or(Value::Null);
                match item.get("version").and_then(Value::as_f64) {
                    Some(version) if version != f64::from(HOSTS_STORAGE_VERSION) => {
                        (migrate(state, version), true)
                    }
                    _ => (state, false),
                }
            }
            _ => (Value::Null, false),
        };
        let (hosts, order, collapsed) = merge(state);
        let changed = hosts != self.hosts || order != self.order || collapsed != self.collapsed;
        self.hosts = hosts;
        self.order = order;
        self.collapsed = collapsed;
        Rehydrated { changed, migrated }
    }
}

/// The first shape only listed host keys; the hosts are found again when they are next read.
fn migrate(persisted: Value, version: f64) -> Value {
    if version < 2.0 || !(persisted.is_object() || persisted.is_array()) {
        return Value::Null;
    }
    persisted
}

/// One stored record, when it is one: an object that carries its own key and a list of
/// sessions. A session this build cannot read is left out of its list, and so is an
/// arrangement that is no list of names; the sessions then list as the server has them.
fn stored_record(key: &str, stored: Option<&Value>) -> Option<RexHostRecord> {
    let mut record: Map<String, Value> = stored?.as_object()?.clone();
    if record.get("key").and_then(Value::as_str) != Some(key) {
        return None;
    }
    let Some(Value::Array(sessions)) = record.insert("sessions".into(), Value::Array(Vec::new()))
    else {
        return None;
    };
    let arranged = record.get("sessionOrder").is_none_or(|order| {
        order
            .as_array()
            .is_some_and(|order| order.iter().all(Value::is_string))
    });
    if !arranged {
        record.remove("sessionOrder");
    }
    let mut record: RexHostRecord = serde_json::from_value(Value::Object(record)).ok()?;
    record.sessions = sessions
        .into_iter()
        .filter_map(|session| serde_json::from_value(session).ok())
        .collect();
    Some(record)
}

/// What the stored state says, as far as it can be read (`merge`).
fn merge(saved: Value) -> (IndexMap<String, RexHostRecord>, Vec<String>, Vec<String>) {
    let mut hosts = IndexMap::new();
    let mut order = Vec::new();
    let keys = saved.get("order").and_then(Value::as_array);
    for key in keys.into_iter().flatten().filter_map(Value::as_str) {
        let stored = saved.get("hosts").and_then(|hosts| hosts.get(key));
        if let Some(record) = stored_record(key, stored) {
            hosts.insert(key.to_owned(), record);
            order.push(key.to_owned());
        }
    }
    // Not only hosts with a record: a host that lists nothing but its open tabs folds too.
    let mut collapsed: Vec<String> = saved
        .get("collapsed")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|key| key.as_str().map(str::to_owned))
        .collect();
    let excess = collapsed.len().saturating_sub(MAX_COLLAPSED);
    collapsed.drain(..excess);
    (hosts, order, collapsed)
}

/// How current a host's sessions are. Until something was tried, a host that takes a
/// connection is not connected, and neither is a WSL distribution that has not been seen to
/// run; this computer needs no connection.
pub fn rex_link_of(links: &HashMap<String, RexLink>, host: &EnvironmentHost) -> RexLink {
    links.get(&host.key).cloned().unwrap_or_else(|| {
        let far = host.profile.is_some() || said(&host.wsl).is_some();
        RexLink::new(if far {
            RexLinkState::Offline
        } else {
            RexLinkState::Live
        })
    })
}

/// The environment host a record stands for, to connect to it or read it.
pub fn rex_record_host(record: &RexHostRecord) -> EnvironmentHost {
    EnvironmentHost {
        key: record.key.clone(),
        label: record.label.clone(),
        profile: record.profile.clone(),
        wsl: said(&record.wsl),
        color: said(&record.color),
        discover: None,
        system_open_ssh: (record.system_open_ssh == Some(true)).then_some(true),
        // A record keeps no icon: the row of a host the sidebar knows shows that host's.
        icon: None,
    }
}

/// Read what is kept under [`HOSTS_STORAGE_NAME`] of the client state, for
/// [`RexHosts::rehydrate`].
pub async fn read_stored_hosts(backend: &Backend) -> ApiResult<Option<String>> {
    backend.client_state_item(HOSTS_STORAGE_NAME).await
}

/// Write [`RexHosts::stored`] to the client state.
pub async fn write_stored_hosts(backend: &Backend, stored: &str) -> ApiResult<()> {
    backend
        .set_client_state_item(HOSTS_STORAGE_NAME, Some(stored))
        .await
}
