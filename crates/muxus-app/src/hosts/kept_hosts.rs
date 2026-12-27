//! The hosts on which something was found that keeps sessions running, Rex or tmux, and
//! their sessions as they were last read: the record keeping of
//! `client/src/state/rex-hosts.ts`.
//!
//! Such a session outlives every connection to its host, so it belongs in the sidebar
//! whether or not anything is connected: it is listed from here, and read again whenever
//! the host can be reached.
//!
//! [`KeptHosts`] is the store's state and its methods are the store's actions; each says
//! whether it changed anything, which is when the caller writes the state back. What is
//! kept between runs is `{ hosts, order, collapsed }` under `muxus-rex-hosts`, version 2,
//! as the TypeScript build writes it ([`KeptHosts::to_item`], [`KeptHosts::from_item`]);
//! loading and saving the item is the caller's. What a reading makes of a host's record is
//! worked out where the server is read (`features::tmux::records::remember_tmux` for
//! tmux) and handed to [`KeptHosts::remember`].

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::ManagedHost;
use super::sidebar_sessions::{KeptLink, KeptLinkState};
use crate::features::environments::model::environment_host_for_managed;
use crate::features::tmux::records::{
    HOSTS_STORAGE_VERSION, ListedHost, Remembered, TmuxHostRecord, order_sessions,
    record_keeps_sessions,
};
use crate::state::tab_state::Edge;

/// Enough for every host a person has Rex on; the oldest are dropped beyond it.
const MAX_HOSTS: usize = 200;

/// Folded hosts remembered; the oldest are unfolded again beyond it.
const MAX_COLLAPSED: usize = 500;

/// How current a host's sessions are. Until something was tried, a host that takes a
/// connection is not connected, and neither is a WSL distribution that has not been seen to
/// run; this computer needs no connection (`rexLinkOf`).
pub fn kept_link_of(links: &HashMap<String, KeptLink>, host: &ListedHost) -> KeptLink {
    links.get(&host.key).cloned().unwrap_or_else(|| {
        let connects = host.is_remote() || host.wsl().is_some_and(|name| !name.is_empty());
        KeptLink::of(if connects {
            KeptLinkState::Offline
        } else {
            KeptLinkState::Live
        })
    })
}

/// A sidebar host as the lists of kept sessions know it: nothing for one that runs no
/// commands (`environmentHostForManaged`, in the shape a record keeps a host).
pub fn listed_host_for_managed(host: &ManagedHost) -> Option<ListedHost> {
    let host = environment_host_for_managed(host)?;
    let mut rest = Map::new();
    if let Some(profile) = &host.profile {
        rest.insert("profile".into(), serde_json::to_value(profile).ok()?);
    }
    if let Some(color) = host.color.filter(|color| !color.is_empty()) {
        rest.insert("color".into(), Value::String(color));
    }
    // A WSL distribution: its sessions start in it, and it has no profile.
    if let Some(distribution) = host.wsl {
        rest.insert("wsl".into(), Value::String(distribution));
    }
    Some(ListedHost {
        key: host.key,
        label: host.label,
        system_open_ssh: host.system_open_ssh == Some(true),
        rest,
    })
}

/// The hosts something that keeps sessions was found on (`RexHostsState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeptHosts {
    pub hosts: HashMap<String, TmuxHostRecord>,
    /// Host keys in the order something was found on them.
    pub order: Vec<String>,
    /// Sidebar hosts whose sessions are folded away, by the key of their row. Any host that
    /// lists something beneath it: its kept sessions, or the tabs open to it, so a key here
    /// need not be a host with a record.
    pub collapsed: Vec<String>,
    /// Per host, for this run only.
    pub links: HashMap<String, KeptLink>,
}

/// The hosts let go when there are more than are kept: those that list nothing first, the
/// ones found longest ago before the others.
fn overflow(order: &[String], hosts: &HashMap<String, TmuxHostRecord>) -> Vec<String> {
    let excess = order.len().saturating_sub(MAX_HOSTS);
    if excess == 0 {
        return Vec::new();
    }
    let first: Vec<&String> = order
        .iter()
        .filter(|key| {
            hosts
                .get(*key)
                .is_some_and(|record| !record_keeps_sessions(Some(record)))
        })
        .take(excess)
        .collect();
    let rest = order
        .iter()
        .filter(|key| !first.contains(key))
        .take(excess - first.len());
    first.iter().copied().chain(rest).cloned().collect()
}

/// The ids of a host's sessions in the order its row lists them.
fn ordered_ids(record: &TmuxHostRecord) -> Vec<String> {
    let ids: Vec<String> = record
        .sessions
        .iter()
        .filter_map(|session| session.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    order_sessions(ids, record.session_order.as_deref(), |id| id.as_str())
}

impl KeptHosts {
    /// How current a host's sessions are.
    pub fn link_of(&self, host: &ListedHost) -> KeptLink {
        kept_link_of(&self.links, host)
    }

    pub fn is_collapsed(&self, key: &str) -> bool {
        self.collapsed.iter().any(|candidate| candidate == key)
    }

    /// Keep what a reading made of the record of the host `key`. A host on which no server
    /// is left is forgotten (`remember`).
    pub fn remember(&mut self, key: &str, remembered: Remembered) -> bool {
        match remembered {
            Remembered::Unchanged => false,
            Remembered::Forgotten => self.forget(key),
            Remembered::Record(record) => self.keep(*record),
        }
    }

    /// Keep a host's record as it is now. A host that is new comes after the ones found
    /// before it, and beyond two hundred hosts the oldest are let go, never this one.
    pub fn keep(&mut self, record: TmuxHostRecord) -> bool {
        let key = record.key.clone();
        match self.hosts.get(&key) {
            Some(previous) if *previous == record => return false,
            Some(_) => {}
            None => self.order.push(key.clone()),
        }
        self.hosts.insert(key.clone(), record);
        let dropped: Vec<String> = overflow(&self.order, &self.hosts)
            .into_iter()
            .filter(|candidate| *candidate != key)
            .collect();
        if !dropped.is_empty() {
            for gone in &dropped {
                self.hosts.remove(gone);
            }
            self.order.retain(|candidate| !dropped.contains(candidate));
        }
        true
    }

    /// Nothing keeps sessions on the host any more, or the host itself is gone.
    pub fn forget(&mut self, key: &str) -> bool {
        if self.hosts.remove(key).is_none() {
            return false;
        }
        self.links.remove(key);
        self.order.retain(|candidate| candidate != key);
        self.collapsed.retain(|candidate| candidate != key);
        true
    }

    /// A host that was only typed has been saved: what was read of it goes on under the
    /// saved host, which is read again from there on.
    pub fn adopt(&mut self, from: &str, host: &ListedHost) -> bool {
        if from == host.key {
            return false;
        }
        let Some(record) = self.hosts.remove(from) else {
            return false;
        };
        self.links.remove(from);
        self.collapsed.retain(|candidate| candidate != from);
        // The saved host has been read itself already: that reading is the one to keep.
        if self.hosts.contains_key(&host.key) {
            self.order.retain(|candidate| candidate != from);
            return true;
        }
        let mut rest = Map::new();
        for field in ["profile", "color"] {
            if let Some(value) = host.rest.get(field).filter(|value| said(value)) {
                rest.insert(field.into(), value.clone());
            }
        }
        if let Some(version) = record.rest.get("version").filter(|value| said(value)) {
            rest.insert("version".into(), version.clone());
        }
        let moved = TmuxHostRecord {
            key: host.key.clone(),
            label: host.label.clone(),
            system_open_ssh: host.system_open_ssh.then_some(true),
            running: record.running,
            servers: record.servers,
            tmux: record.tmux,
            sessions: record.sessions,
            session_order: record.session_order,
            seen_at: record.seen_at,
            hidden: None,
            monitor_sessions: (record.monitor_sessions == Some(true)).then_some(true),
            asks: (record.asks == Some(true)).then_some(true),
            rest,
        };
        self.hosts.insert(host.key.clone(), moved);
        for candidate in &mut self.order {
            if candidate == from {
                candidate.clone_from(&host.key);
            }
        }
        true
    }

    /// One of the choices a person made for a host, which a record only says when it is on.
    fn choose(
        &mut self,
        key: &str,
        on: bool,
        choice: impl Fn(&mut TmuxHostRecord) -> &mut Option<bool>,
    ) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        let chosen = choice(record);
        if chosen.unwrap_or(false) == on {
            return false;
        }
        *chosen = on.then_some(true);
        true
    }

    /// Take a host out of the sidebar by hand, or put it back; finding something there
    /// again does not bring it back.
    pub fn set_hidden(&mut self, key: &str, hidden: bool) -> bool {
        self.choose(key, hidden, |record| &mut record.hidden)
    }

    /// Watch a host's sessions even when no terminal is open.
    pub fn set_monitoring(&mut self, key: &str, enabled: bool) -> bool {
        self.choose(key, enabled, |record| &mut record.monitor_sessions)
    }

    /// The host's login asks for something only a person can give.
    pub fn set_asks(&mut self, key: &str, asks: bool) -> bool {
        self.choose(key, asks, |record| &mut record.asks)
    }

    pub fn set_collapsed(&mut self, key: &str, collapsed: bool) -> bool {
        if self.is_collapsed(key) == collapsed {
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

    pub fn set_link(&mut self, key: &str, link: KeptLink) -> bool {
        if self.links.get(key) == Some(&link) {
            return false;
        }
        self.links.insert(key.to_owned(), link);
        true
    }

    /// The host itself stopped, as a WSL distribution does: nothing it kept running is
    /// left. What was found on it stays known, so that a session can be started there
    /// again. `now` is in milliseconds since the epoch.
    pub fn stopped(&mut self, key: &str, now: i64) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        if record.sessions.is_empty() && !record.running {
            return false;
        }
        record.running = false;
        record.sessions = Vec::new();
        record.seen_at = now;
        true
    }

    /// Move one of a host's sessions to sit before or after another of them.
    pub fn place_session(&mut self, key: &str, session: &str, target: &str, edge: Edge) -> bool {
        let Some(record) = self.hosts.get_mut(key) else {
            return false;
        };
        if session == target {
            return false;
        }
        let before = ordered_ids(record);
        let listed = |id: &str| before.iter().any(|candidate| candidate == id);
        if !listed(session) || !listed(target) {
            return false;
        }
        let mut after: Vec<String> = before
            .iter()
            .filter(|id| id.as_str() != session)
            .cloned()
            .collect();
        let Some(at) = after.iter().position(|id| id == target) else {
            return false;
        };
        after.insert(at + usize::from(edge == Edge::After), session.to_owned());
        if before == after {
            return false;
        }
        record.session_order = Some(after);
        true
    }

    /// What is kept between runs: the hosts, their order and what is folded, but not how
    /// they are connected (`partialize`).
    pub fn stored(&self) -> Value {
        let mut hosts = Map::new();
        // In the order they were found, and then whatever the order does not name.
        let mut unordered: Vec<&String> = self
            .hosts
            .keys()
            .filter(|key| !self.order.contains(key))
            .collect();
        unordered.sort();
        for key in self.order.iter().chain(unordered) {
            if let Some(record) = self.hosts.get(key)
                && let Ok(record) = serde_json::to_value(record)
            {
                hosts.insert(key.clone(), record);
            }
        }
        json!({ "hosts": hosts, "order": self.order, "collapsed": self.collapsed })
    }

    /// The item written under `muxus-rex-hosts` of the client state:
    /// `{"state":{…},"version":2}`.
    pub fn to_item(&self) -> String {
        json!({ "state": self.stored(), "version": HOSTS_STORAGE_VERSION }).to_string()
    }

    /// The hosts as they were stored; none for nothing stored and for something that cannot
    /// be read.
    pub fn from_item(item: Option<&str>) -> Self {
        let mut hosts = Self::default();
        hosts.take_item(item);
        hosts
    }

    /// Take over what is stored: at startup, and whenever another window wrote it, a host
    /// added or removed there, a group folded, a fresher reading. Each window keeps the
    /// connections it holds itself (`links`), which the stored list does not carry
    /// (`followRexHostsFromOtherWindows`). An item that is no JSON changes nothing.
    pub fn take_item(&mut self, item: Option<&str>) -> bool {
        let persisted = match item {
            None => None,
            Some(text) => match persisted_state(text) {
                Ok(state) => state,
                Err(_) => return false,
            },
        };
        let (hosts, order, collapsed) = merged(persisted.as_ref());
        if self.hosts == hosts && self.order == order && self.collapsed == collapsed {
            return false;
        }
        self.hosts = hosts;
        self.order = order;
        self.collapsed = collapsed;
        true
    }
}

/// JavaScript's truthiness, for what a record only carries when it says something.
fn said(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(said) => *said,
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// The state inside a stored item, brought to this version (`migrate`). The first shape
/// only listed host keys; the hosts are found again when they are next read.
fn persisted_state(item: &str) -> Result<Option<Value>, serde_json::Error> {
    let envelope: Value = serde_json::from_str(item)?;
    let state = envelope.get("state").cloned();
    let Some(version) = envelope.get("version").and_then(Value::as_f64) else {
        return Ok(state);
    };
    if version == f64::from(HOSTS_STORAGE_VERSION) {
        return Ok(state);
    }
    let listable = state
        .as_ref()
        .is_some_and(|state| state.is_object() || state.is_array());
    Ok(state.filter(|_| version >= 2.0 && listable))
}

/// One stored record, where it is one the lists can show.
fn stored_record(key: &str, record: &Value) -> Option<TmuxHostRecord> {
    let mut fields = record.as_object()?.clone();
    if fields.get("key").and_then(Value::as_str) != Some(key)
        || !fields.get("sessions").is_some_and(Value::is_array)
    {
        return None;
    }
    // An arrangement that is no list of names is let go; the sessions list as the server has them.
    let arranged = fields.get("sessionOrder").is_none_or(|order| {
        order
            .as_array()
            .is_some_and(|ids| ids.iter().all(Value::is_string))
    });
    if !arranged {
        fields.remove("sessionOrder");
    }
    serde_json::from_value(Value::Object(fields)).ok()
}

type Stored = (HashMap<String, TmuxHostRecord>, Vec<String>, Vec<String>);

/// A list of a stored state, or nothing where the state has no such list.
fn stored_list<'a>(persisted: Option<&'a Value>, field: &str) -> &'a [Value] {
    persisted
        .and_then(|saved| saved.get(field))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// What is taken in of a stored state: only what can be listed (`merge`).
fn merged(persisted: Option<&Value>) -> Stored {
    let saved_hosts = persisted.and_then(|saved| saved.get("hosts"));
    let mut hosts = HashMap::new();
    let mut order = Vec::new();
    for key in stored_list(persisted, "order")
        .iter()
        .filter_map(Value::as_str)
    {
        let Some(record) = saved_hosts
            .and_then(|hosts| hosts.get(key))
            .and_then(|record| stored_record(key, record))
        else {
            continue;
        };
        hosts.insert(key.to_owned(), record);
        order.push(key.to_owned());
    }
    // Not only hosts with a record: a host that lists nothing but its open tabs folds too.
    let mut collapsed: Vec<String> = stored_list(persisted, "collapsed")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let excess = collapsed.len().saturating_sub(MAX_COLLAPSED);
    collapsed.drain(..excess);
    (hosts, order, collapsed)
}

#[cfg(test)]
mod tests {
    use muxus_core::tmux::{SessionServer, TmuxEnvironment, TmuxSession};

    use super::*;
    use crate::features::tmux::records::{TmuxFound, remember_tmux};
    use crate::hosts::sidebar_sessions::KeptLinkReason;
    use crate::hosts::sidebar_sessions::fixtures::{record, session, ssh_host};

    // tests/unit/client/rex-host-records.test.ts, the cases of the record keeping. What a
    // reading makes of a record (`recordAfter`) is tested where it is worked out.

    const BUILD: &str = "config:build-01";
    /// 2026-12-08T10:00:00Z, the time the TypeScript tests set the clock to.
    const NOW: i64 = 1_796_724_000_000;

    fn build() -> ListedHost {
        let mut host = ListedHost::remote(
            BUILD,
            "build-01",
            json!({ "kind": "ssh", "target": "build-01", "useConfig": true }),
        );
        host.rest.insert("color".into(), "#22c55e".into());
        host
    }

    fn typed() -> ListedHost {
        ssh_host("target:alice@devbox", "alice@devbox", "alice@devbox")
    }

    /// The record a reading of a Rex server leaves of a host.
    fn found(host: &ListedHost, sessions: &[TmuxSession]) -> TmuxHostRecord {
        let mut record = record(host, sessions);
        if let Some(color) = host.rest.get("color") {
            record.rest.insert("color".into(), color.clone());
        }
        record.seen_at = NOW;
        record
    }

    fn with(records: Vec<TmuxHostRecord>) -> KeptHosts {
        let mut hosts = KeptHosts::default();
        for record in records {
            assert!(hosts.keep(record));
        }
        hosts
    }

    fn ids(hosts: &KeptHosts, key: &str) -> Vec<String> {
        ordered_ids(&hosts.hosts[key])
    }

    fn written(record: &TmuxHostRecord) -> Value {
        serde_json::to_value(record).expect("a record")
    }

    fn offline(reason: KeptLinkReason, problem: Option<&str>) -> KeptLink {
        KeptLink {
            state: KeptLinkState::Offline,
            reason: Some(reason),
            problem: problem.map(Into::into),
        }
    }

    #[test]
    fn are_kept_with_their_sessions_in_the_order_they_were_found() {
        let mut hosts = with(vec![
            found(&build(), &[session("work")]),
            found(&ListedHost::local(), &[]),
        ]);
        assert_eq!(hosts.order, [BUILD, "local"]);
        assert_eq!(
            written(&hosts.hosts["local"]),
            json!({ "key": "local", "label": "This computer", "running": true, "sessions": [], "seenAt": NOW })
        );

        // Read again: the place in the list stays, the sessions follow.
        assert!(hosts.keep(found(&build(), &[session("work"), session("logs")])));
        assert_eq!(hosts.order, [BUILD, "local"]);
        assert_eq!(hosts.hosts[BUILD].sessions.len(), 2);
    }

    #[test]
    fn are_not_written_again_for_a_reading_that_says_the_same_but_for_the_minute_it_was_read_in() {
        let mut hosts = KeptHosts::default();
        let host = build();
        assert!(read_tmux(&mut hosts, &host, &["work"], NOW));
        let first = hosts.clone();

        assert!(!read_tmux(&mut hosts, &host, &["work"], NOW + 4_000));
        assert_eq!(hosts, first);

        assert!(read_tmux(&mut hosts, &host, &["work"], NOW + 64_000));
        assert_eq!(hosts.hosts[BUILD].seen_at, NOW + 64_000);

        // A change is kept at once.
        assert!(read_tmux(
            &mut hosts,
            &host,
            &["work", "logs"],
            NOW + 65_000
        ));
        assert_eq!(hosts.hosts[BUILD].seen_at, NOW + 65_000);
    }

    /// Not in the TypeScript tests, where the store works a reading out itself: what it does
    /// with one that was worked out for it.
    #[test]
    fn take_a_reading_that_says_nothing_new_and_let_go_of_a_host_no_server_is_left_on() {
        let mut hosts = with(vec![found(&build(), &[session("work")])]);
        let before = hosts.clone();
        assert!(!hosts.remember(BUILD, Remembered::Unchanged));
        assert!(!hosts.keep(found(&build(), &[session("work")])));
        assert_eq!(hosts, before);
        // A host no server is left on goes.
        assert!(hosts.remember(BUILD, Remembered::Forgotten));
        assert_eq!(hosts, KeptHosts::default());
    }

    #[test]
    fn keep_what_the_person_chose_for_them_across_readings() {
        let mut hosts = KeptHosts::default();
        let host = build();
        read_tmux(&mut hosts, &host, &["work"], NOW);
        assert!(hosts.set_hidden(BUILD, true));
        assert!(hosts.set_asks(BUILD, true));
        assert!(hosts.set_monitoring(BUILD, true));
        assert!(read_tmux(&mut hosts, &host, &["work", "logs"], NOW + 1_000));
        let chosen = written(&hosts.hosts[BUILD]);
        assert_eq!(
            (
                &chosen["hidden"],
                &chosen["asks"],
                &chosen["monitorSessions"]
            ),
            (&json!(true), &json!(true), &json!(true))
        );

        assert!(hosts.set_hidden(BUILD, false));
        assert!(hosts.set_asks(BUILD, false));
        assert!(hosts.set_monitoring(BUILD, false));
        let chosen = written(&hosts.hosts[BUILD]);
        for choice in ["hidden", "asks", "monitorSessions"] {
            assert!(chosen.get(choice).is_none(), "{choice}");
        }
    }

    #[test]
    fn change_nothing_where_nothing_changes() {
        let mut hosts = with(vec![found(&build(), &[])]);
        let before = hosts.clone();
        assert!(!hosts.set_hidden(BUILD, false));
        assert!(!hosts.set_asks(BUILD, false));
        assert!(!hosts.set_monitoring(BUILD, false));
        assert!(!hosts.set_collapsed(BUILD, false));
        assert!(!hosts.set_hidden("config:unknown", true));
        assert!(!hosts.set_asks("config:unknown", true));
        assert!(!hosts.forget("config:unknown"));
        assert_eq!(hosts, before);

        let unreachable = offline(KeptLinkReason::Unreachable, Some("timed out"));
        assert!(hosts.set_link(BUILD, unreachable.clone()));
        assert!(!hosts.set_link(BUILD, unreachable));
        assert!(hosts.set_link(
            BUILD,
            offline(KeptLinkReason::Unreachable, Some("no route to host"))
        ));
        assert!(hosts.set_link(BUILD, offline(KeptLinkReason::Login, None)));
        assert_eq!(hosts.links[BUILD], offline(KeptLinkReason::Login, None));
    }

    #[test]
    fn are_forgotten_with_everything_said_about_them() {
        let mut hosts = with(vec![found(&build(), &[]), found(&ListedHost::local(), &[])]);
        hosts.set_collapsed(BUILD, true);
        hosts.set_collapsed("local", true);
        hosts.set_link(BUILD, KeptLink::of(KeptLinkState::Live));
        assert!(hosts.forget(BUILD));
        assert_eq!(hosts.hosts.keys().collect::<Vec<_>>(), ["local"]);
        assert_eq!(hosts.order, ["local"]);
        assert_eq!(hosts.collapsed, ["local"]);
        assert!(hosts.links.is_empty());
    }

    #[test]
    fn fold_and_unfold() {
        let mut hosts = KeptHosts::default();
        assert!(hosts.set_collapsed(BUILD, true));
        assert!(!hosts.set_collapsed(BUILD, true));
        assert_eq!(hosts.collapsed, [BUILD]);
        assert!(hosts.is_collapsed(BUILD));
        assert!(hosts.set_collapsed(BUILD, false));
        assert!(hosts.collapsed.is_empty());
    }

    #[test]
    fn remember_the_folds_of_a_few_hundred_rows_and_let_go_of_the_oldest_beyond() {
        let mut hosts = KeptHosts::default();
        for index in 0..502 {
            hosts.set_collapsed(&format!("ssh:host-{index}"), true);
        }
        assert_eq!(hosts.collapsed.len(), 500);
        assert_eq!(hosts.collapsed[0], "ssh:host-2");
        assert_eq!(hosts.collapsed[499], "ssh:host-501");
    }

    #[test]
    fn move_to_the_saved_host_when_a_typed_one_is_saved() {
        let mut saved = ssh_host("ssh:devbox", "devbox", "devbox");
        saved.rest.insert("color".into(), "#3b82f6".into());
        let mut read = found(&typed(), &[session("debug")]);
        read.rest.insert("version".into(), "1.0.2".into());
        let mut hosts = with(vec![
            found(&ListedHost::local(), &[]),
            read,
            found(&build(), &[]),
        ]);
        let typed_key = typed().key;
        hosts.set_asks(&typed_key, true);
        hosts.set_hidden(&typed_key, true);
        hosts.set_collapsed(&typed_key, true);
        hosts.set_link(&typed_key, KeptLink::of(KeptLinkState::Live));

        assert!(hosts.adopt(&typed_key, &saved));
        // In its place, with what was read of it; shown again, and read again from there on.
        assert_eq!(hosts.order, ["local", "ssh:devbox", BUILD]);
        assert!(!hosts.hosts.contains_key(&typed_key));
        assert_eq!(
            written(&hosts.hosts["ssh:devbox"]),
            json!({
                "key": "ssh:devbox",
                "label": "devbox",
                "profile": { "kind": "ssh", "target": "devbox" },
                "color": "#3b82f6",
                "version": "1.0.2",
                "running": true,
                "sessions": [session("debug")],
                "seenAt": NOW,
                "asks": true,
            })
        );
        assert!(hosts.collapsed.is_empty());
        assert!(hosts.links.is_empty());
    }

    #[test]
    fn keep_what_was_read_of_the_saved_host_itself_when_both_were() {
        let typed = ssh_host("target:build-01", "build-01", "build-01");
        let mut hosts = with(vec![
            found(&build(), &[session("work")]),
            found(&typed, &[session("old")]),
        ]);
        let kept = hosts.hosts[BUILD].clone();

        assert!(hosts.adopt(&typed.key, &build()));
        assert_eq!(hosts.order, [BUILD]);
        assert_eq!(hosts.hosts, HashMap::from([(BUILD.to_owned(), kept)]));

        // Nothing to move: an unknown host, or a host onto itself.
        let before = hosts.clone();
        assert!(!hosts.adopt("target:unknown", &build()));
        assert!(!hosts.adopt(BUILD, &build()));
        assert_eq!(hosts, before);
    }

    #[test]
    fn drop_the_oldest_beyond_two_hundred() {
        let mut hosts = KeptHosts::default();
        for index in 0..203 {
            let host = ListedHost {
                key: format!("config:host-{index}"),
                label: format!("host-{index}"),
                ..build()
            };
            hosts.keep(found(&host, &[]));
        }
        assert_eq!(hosts.order.len(), 200);
        assert_eq!(hosts.order[0], "config:host-3");
        assert_eq!(hosts.hosts.len(), 200);
        assert!(!hosts.hosts.contains_key("config:host-0"));
    }

    /// Not in the TypeScript tests: the rule of `overflow` that a host which lists nothing
    /// goes before an older one that does.
    #[test]
    fn let_go_of_a_host_that_lists_nothing_before_an_older_one_that_does() {
        let mut hosts = KeptHosts::default();
        let numbered = |index: usize| ListedHost {
            key: format!("config:host-{index}"),
            label: format!("host-{index}"),
            ..build()
        };
        for index in 0..100 {
            hosts.keep(found(&numbered(index), &[]));
        }
        // tmux alone, and it keeps no session.
        let mut idle = found(&ssh_host("ssh:idle", "idle", "idle"), &[]);
        idle.servers = Some(vec![SessionServer::Tmux]);
        idle.running = false;
        hosts.keep(idle);
        for index in 100..200 {
            hosts.keep(found(&numbered(index), &[]));
        }
        assert_eq!(hosts.order.len(), 200);
        assert!(!hosts.hosts.contains_key("ssh:idle"));
        assert_eq!(hosts.order[0], "config:host-0");
    }

    // the order of a host's sessions

    #[test]
    fn puts_a_session_before_or_after_another() {
        let sessions = [session("work"), session("test"), session("logs")];
        let mut hosts = with(vec![found(&build(), &sessions)]);
        // The server's order until a session is moved.
        assert_eq!(hosts.hosts[BUILD].session_order, None);
        assert_eq!(
            ids(&hosts, BUILD),
            ["session:work", "session:test", "session:logs"]
        );

        assert!(hosts.place_session(BUILD, "session:logs", "session:work", Edge::Before));
        assert_eq!(
            ids(&hosts, BUILD),
            ["session:logs", "session:work", "session:test"]
        );
        assert!(hosts.place_session(BUILD, "session:logs", "session:test", Edge::After));
        assert_eq!(
            ids(&hosts, BUILD),
            ["session:work", "session:test", "session:logs"]
        );
        assert!(hosts.place_session(BUILD, "session:work", "session:test", Edge::After));
        assert_eq!(
            ids(&hosts, BUILD),
            ["session:test", "session:work", "session:logs"]
        );
        // What the server lists is left as it was read.
        let read: Vec<&str> = hosts.hosts[BUILD]
            .sessions
            .iter()
            .filter_map(|session| session["id"].as_str())
            .collect();
        assert_eq!(read, ["session:work", "session:test", "session:logs"]);
    }

    #[test]
    fn changes_nothing_for_a_move_that_goes_nowhere() {
        let mut hosts = with(vec![found(&build(), &[session("work"), session("test")])]);
        let before = hosts.clone();
        for (key, session, target, edge) in [
            (BUILD, "session:work", "session:work", Edge::Before),
            (BUILD, "session:work", "session:test", Edge::Before),
            (BUILD, "session:test", "session:work", Edge::After),
            (BUILD, "session:gone", "session:work", Edge::Before),
            (BUILD, "session:work", "session:gone", Edge::Before),
            (
                "config:nowhere",
                "session:work",
                "session:test",
                Edge::After,
            ),
        ] {
            assert!(
                !hosts.place_session(key, session, target, edge),
                "{key} {session} {target}"
            );
        }
        assert_eq!(hosts, before);
    }

    /// A reading of the host's tmux, kept the way the window keeps it.
    fn read_tmux(hosts: &mut KeptHosts, host: &ListedHost, names: &[&str], now: i64) -> bool {
        let sessions = names
            .iter()
            .map(|name| TmuxSession {
                server: Some(SessionServer::Tmux),
                ..session(name)
            })
            .collect();
        let found = TmuxFound::Found(TmuxEnvironment {
            version: None,
            sessions,
            unsupported: None,
        });
        let remembered = remember_tmux(host, hosts.hosts.get(&host.key), &found, now);
        hosts.remember(&host.key, remembered)
    }

    #[test]
    fn the_order_holds_across_readings_with_a_new_session_after_the_others_and_an_ended_one_let_go()
    {
        let mut hosts = KeptHosts::default();
        let host = build();
        assert!(read_tmux(&mut hosts, &host, &["work", "test", "logs"], NOW));
        // The same again within the minute is nothing to keep.
        assert!(!read_tmux(
            &mut hosts,
            &host,
            &["work", "test", "logs"],
            NOW + 4_000
        ));
        hosts.place_session(BUILD, "session:logs", "session:work", Edge::Before);

        read_tmux(
            &mut hosts,
            &host,
            &["work", "test", "logs", "new"],
            NOW + 5_000,
        );
        assert_eq!(
            ids(&hosts, BUILD),
            [
                "session:logs",
                "session:work",
                "session:test",
                "session:new"
            ]
        );

        read_tmux(&mut hosts, &host, &["work", "logs", "new"], NOW + 6_000);
        assert_eq!(
            hosts.hosts[BUILD].session_order.as_deref(),
            Some(&["session:logs".to_owned(), "session:work".to_owned()][..])
        );
        assert_eq!(
            ids(&hosts, BUILD),
            ["session:logs", "session:work", "session:new"]
        );

        // The last arranged session ends: nothing is left to arrange.
        read_tmux(&mut hosts, &host, &["new"], NOW + 7_000);
        assert_eq!(hosts.hosts[BUILD].session_order, None);
    }

    #[test]
    fn the_order_outlasts_a_server_that_stopped_and_came_back() {
        let mut hosts = KeptHosts::default();
        let host = build();
        read_tmux(&mut hosts, &host, &["work", "test"], NOW);
        hosts.place_session(BUILD, "session:test", "session:work", Edge::Before);
        read_tmux(&mut hosts, &host, &[], NOW + 1_000);
        assert_eq!(
            hosts.hosts[BUILD].session_order.as_deref(),
            Some(&["session:test".to_owned(), "session:work".to_owned()][..])
        );
        read_tmux(&mut hosts, &host, &["work", "test"], NOW + 2_000);
        assert_eq!(ids(&hosts, BUILD), ["session:test", "session:work"]);
    }

    #[test]
    fn the_order_moves_with_a_typed_host_that_is_saved() {
        let saved = ssh_host("ssh:devbox", "devbox", "devbox");
        let mut hosts = with(vec![found(&typed(), &[session("work"), session("test")])]);
        let typed_key = typed().key;
        hosts.place_session(&typed_key, "session:test", "session:work", Edge::Before);
        hosts.adopt(&typed_key, &saved);
        assert_eq!(ids(&hosts, "ssh:devbox"), ["session:test", "session:work"]);
    }

    /// Not in the TypeScript tests (`stopped` has none): a host that stopped keeps nothing
    /// running, and is known still.
    #[test]
    fn a_host_that_stopped_keeps_nothing_running_and_is_known_still() {
        let mut hosts = with(vec![found(&build(), &[session("work")])]);
        assert!(hosts.stopped(BUILD, NOW + 9_000));
        let record = &hosts.hosts[BUILD];
        assert!(record.sessions.is_empty() && !record.running);
        assert_eq!(record.seen_at, NOW + 9_000);
        assert_eq!(hosts.order, [BUILD]);
        // Nothing more to stop, and nothing of a host that is not known.
        assert!(!hosts.stopped(BUILD, NOW + 10_000));
        assert!(!hosts.stopped("config:unknown", NOW));
    }

    // the list kept between runs

    fn saved_record(key: &str) -> Value {
        json!({ "key": key, "label": key, "running": true, "sessions": [session("work")], "seenAt": 1 })
    }

    fn with_fields(mut record: Value, extra: Value) -> Value {
        if let (Some(record), Some(extra)) = (record.as_object_mut(), extra.as_object()) {
            record.extend(extra.clone());
        }
        record
    }

    fn item(state: Value, version: u32) -> String {
        json!({ "state": state, "version": version }).to_string()
    }

    #[test]
    fn holds_the_hosts_their_order_and_what_is_folded_but_not_how_they_are_connected() {
        let mut hosts = with(vec![found(&build(), &[session("work")])]);
        hosts.set_collapsed(BUILD, true);
        hosts.set_link(BUILD, KeptLink::of(KeptLinkState::Live));
        assert_eq!(
            hosts.stored(),
            json!({
                "hosts": { BUILD: written(&hosts.hosts[BUILD]) },
                "order": [BUILD],
                "collapsed": [BUILD],
            })
        );
        let written: Value = serde_json::from_str(&hosts.to_item()).expect("json");
        assert_eq!(written, json!({ "state": hosts.stored(), "version": 2 }));

        // Read back it is the same, without the connections.
        let read = KeptHosts::from_item(Some(&hosts.to_item()));
        assert_eq!(
            read,
            KeptHosts {
                links: HashMap::new(),
                ..hosts
            }
        );
    }

    #[test]
    fn starts_empty_from_the_first_shape_which_only_named_the_hosts() {
        let first = item(json!({ "keys": ["local", "config:build-01"] }), 1);
        assert_eq!(KeptHosts::from_item(Some(&first)), KeptHosts::default());
        assert_eq!(
            KeptHosts::from_item(Some(&item(Value::Null, 2))),
            KeptHosts::default()
        );
        assert_eq!(KeptHosts::from_item(None), KeptHosts::default());
        assert_eq!(KeptHosts::from_item(Some("not json")), KeptHosts::default());
        let saved = json!({ "hosts": { "local": saved_record("local") }, "order": ["local"], "collapsed": [] });
        assert_eq!(
            KeptHosts::from_item(Some(&item(saved.clone(), 2))).stored(),
            saved
        );
        // What a later version wrote is taken as it is, as far as it can be listed.
        assert_eq!(
            KeptHosts::from_item(Some(&item(saved.clone(), 3))).stored(),
            saved
        );
    }

    #[test]
    fn takes_in_only_what_it_can_list() {
        let merged = KeptHosts::from_item(Some(&item(
            json!({
                "hosts": {
                    "local": with_fields(saved_record("local"), json!({ "asks": true })),
                    "config:broken": { "key": "config:broken", "label": "broken", "sessions": "none" },
                    "config:mismatch": saved_record("config:other"),
                    "config:orphan": saved_record("config:orphan"),
                },
                "order": ["config:missing", "local", "config:broken", "config:mismatch"],
                "collapsed": ["local", "config:broken", "config:gone"],
            }),
            2,
        )));
        assert_eq!(merged.order, ["local"]);
        assert_eq!(
            merged.stored()["hosts"],
            json!({ "local": with_fields(saved_record("local"), json!({ "asks": true })) })
        );
        // Any row folds, not only a host Rex was found on: a host with nothing but tabs beneath it too.
        assert_eq!(merged.collapsed, ["local", "config:broken", "config:gone"]);
        assert!(merged.links.is_empty());

        // An order of sessions that is no list of names is let go, and the host is kept.
        let arranged = KeptHosts::from_item(Some(&item(
            json!({
                "hosts": {
                    "local": with_fields(saved_record("local"), json!({ "sessionOrder": ["session:work"] })),
                    "config:odd": with_fields(saved_record("config:odd"), json!({ "sessionOrder": { "0": "session:work" } })),
                    "config:mixed": with_fields(saved_record("config:mixed"), json!({ "sessionOrder": ["session:work", 7] })),
                },
                "order": ["local", "config:odd", "config:mixed"],
                "collapsed": [],
            }),
            2,
        )));
        assert_eq!(
            arranged.stored()["hosts"],
            json!({
                "local": with_fields(saved_record("local"), json!({ "sessionOrder": ["session:work"] })),
                "config:odd": saved_record("config:odd"),
                "config:mixed": saved_record("config:mixed"),
            })
        );

        // Nothing saved, or something else entirely.
        let odd = item(json!({ "hosts": [], "order": "x", "collapsed": 3 }), 2);
        assert_eq!(KeptHosts::from_item(Some(&odd)), KeptHosts::default());
    }

    /// Not in the TypeScript tests: what the other build keeps of a host and this one does
    /// not read stays in the record.
    #[test]
    fn writes_back_what_it_does_not_read_of_a_record() {
        let record = with_fields(
            saved_record(BUILD),
            json!({
                "profile": { "kind": "ssh", "target": "build-01", "useConfig": true },
                "version": "1.0.2",
                "servers": ["rex", "tmux"],
                "tmux": { "version": "3.4" },
                "somethingNew": { "kept": [1, 2] },
            }),
        );
        let state = json!({ "hosts": { BUILD: record }, "order": [BUILD], "collapsed": [] });
        assert_eq!(
            KeptHosts::from_item(Some(&item(state.clone(), 2))).stored(),
            state
        );
    }

    // what another window wrote

    #[test]
    fn what_another_window_wrote_is_taken_over_while_the_connections_this_window_holds_stay_its_own()
     {
        let mut hosts = with(vec![found(&build(), &[session("work")])]);
        hosts.set_link(BUILD, KeptLink::of(KeptLinkState::Live));

        // The other window found Rex on this computer too, and took build-01 out of its sidebar.
        let theirs = json!({
            "hosts": {
                BUILD: with_fields(written(&hosts.hosts[BUILD]), json!({ "hidden": true })),
                "local": { "key": "local", "label": "This computer", "running": true, "sessions": [session("notes")], "seenAt": 1 },
            },
            "order": [BUILD, "local"],
            "collapsed": ["local"],
        });
        assert!(hosts.take_item(Some(&item(theirs.clone(), 2))));
        assert_eq!(hosts.order, [BUILD, "local"]);
        assert_eq!(hosts.hosts[BUILD].hidden, Some(true));
        assert_eq!(hosts.collapsed, ["local"]);
        assert_eq!(hosts.links[BUILD], KeptLink::of(KeptLinkState::Live));
        // The same again is no change, and neither is something that cannot be read.
        assert!(!hosts.take_item(Some(&item(theirs, 2))));
        assert!(!hosts.take_item(Some("not json")));
        assert_eq!(hosts.order, [BUILD, "local"]);
    }

    // tests/unit/client/wsl-hosts.test.ts

    #[test]
    fn a_distribution_has_no_connection_to_make_its_sessions_are_offline_until_it_is_seen_to_run() {
        let mut lab = ListedHost {
            key: "wsl:containerlab".into(),
            label: "Containerlab".into(),
            ..ListedHost::default()
        };
        lab.rest.insert("wsl".into(), "Containerlab".into());
        let mut hosts = KeptHosts::default();
        assert_eq!(hosts.link_of(&lab), KeptLink::of(KeptLinkState::Offline));
        hosts.set_link(&lab.key, KeptLink::of(KeptLinkState::Live));
        assert_eq!(hosts.link_of(&lab), KeptLink::of(KeptLinkState::Live));
        assert_eq!(
            hosts.link_of(&ListedHost::local()),
            KeptLink::of(KeptLinkState::Live)
        );
        // A host that takes a connection has none until something was tried.
        assert_eq!(
            kept_link_of(&HashMap::new(), &build()),
            KeptLink::of(KeptLinkState::Offline)
        );
    }

    // The TypeScript build lists a sidebar host as the object the host lists make of it;
    // here a record's shape stands for it.

    #[test]
    fn a_sidebar_host_is_listed_under_the_key_of_its_row_with_how_it_connects() {
        use crate::hosts::test_support;
        use crate::model::HostMetadata;

        let mut entry = test_support::ssh_host("build-01", Some("Lab"));
        entry.metadata = Some(HostMetadata {
            color: Some("#16a34a".into()),
            system_open_ssh: Some(true),
            ..entry.metadata.unwrap_or_default()
        });
        let host = ManagedHost::ssh(entry);
        let listed = listed_host_for_managed(&host).expect("a host that runs commands");
        assert_eq!(listed.key, host.key());
        assert_eq!(listed.label, "build-01");
        assert!(listed.is_remote());
        assert!(listed.system_open_ssh);
        assert_eq!(listed.rest["profile"]["target"], "build-01");
        assert_eq!(listed.color(), Some("#16a34a"));
        assert_eq!(listed.wsl(), None);
    }

    #[test]
    fn a_wsl_distribution_is_listed_by_its_name_and_connects_through_nothing() {
        use crate::hosts::managed::WslHostEntry;

        let host = ManagedHost::wsl(WslHostEntry {
            name: "Ubuntu".into(),
            launcher: Default::default(),
            automatic: true,
            metadata: Default::default(),
            sort_order: None,
        });
        let listed = listed_host_for_managed(&host).expect("a host that runs commands");
        assert_eq!(listed.key, "wsl:ubuntu");
        assert_eq!(listed.label, "Ubuntu");
        assert_eq!(listed.wsl(), Some("Ubuntu"));
        assert!(!listed.rest.contains_key("profile"));
    }
}
