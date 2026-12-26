//! The monitor's rows (`client/src/host-monitor-rows.ts`): every host the backend
//! reads, named the way the sidebar names it, then the kept hosts that have no
//! connection yet.

use std::collections::{BTreeSet, HashMap, HashSet};

use muxus_core::host_monitor::MonitoredHost;

use super::keep::{KeptHostState, KeptHostStatus};
use super::model::{
    MonitorReading, MonitorRowStatus, SortableMonitorRow, monitored_host_address,
    monitored_host_fallback_label,
};
use crate::features::environments::model::EnvironmentHost;

/// One line of the monitor: a connected host, or one the monitor is still connecting to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonitorRow {
    pub id: String,
    pub label: String,
    /// `user@address`, shown dimmed beside the name when it says more than the name.
    pub address: Option<String>,
    pub color: Option<String>,
    /// This computer.
    pub local: bool,
    /// The backend's row; absent while a kept host has no connection yet.
    pub host: Option<MonitoredHost>,
    /// The sidebar host or ad-hoc target behind the row: how sessions to it open.
    pub source: Option<EnvironmentHost>,
    /// On the keep-connected list.
    pub kept: bool,
    /// How the monitor's own connection to a kept host stands.
    pub kept_state: Option<KeptHostState>,
    pub reading: MonitorReading,
    /// Stays first whatever the order.
    pub pinned: bool,
}

impl SortableMonitorRow for MonitorRow {
    fn label(&self) -> &str {
        &self.label
    }

    fn reading(&self) -> &MonitorReading {
        &self.reading
    }

    fn pinned(&self) -> bool {
        self.pinned
    }
}

/// The monitor's rows. `kept_hosts` is the keep-connected list, resolved to hosts that
/// still exist; `resolve` gives the sidebar host or ad-hoc target a connection was dialed
/// for (`buildMonitorRows`).
pub fn build_monitor_rows(
    hosts: &[MonitoredHost],
    readings: &HashMap<String, MonitorReading>,
    kept_hosts: &[EnvironmentHost],
    kept_states: &HashMap<String, KeptHostState>,
    resolve: impl Fn(&MonitoredHost) -> Option<EnvironmentHost>,
) -> Vec<MonitorRow> {
    let kept_by_conn: HashMap<&str, &EnvironmentHost> = kept_hosts
        .iter()
        .filter_map(|host| {
            let conn_id = kept_states.get(&host.key)?.conn_id.as_deref()?;
            Some((conn_id, host))
        })
        .collect();
    let mut shown: HashSet<&str> = HashSet::new();
    let mut rows = Vec::with_capacity(hosts.len() + kept_hosts.len());
    for host in hosts {
        let local = host.is_local();
        let resolved = if local { None } else { resolve(host) };
        // The connection the monitor dialed names its host for certain; a session's
        // connection is matched to a sidebar host by what was dialed.
        let kept = host
            .conn_ids
            .iter()
            .find_map(|conn_id| kept_by_conn.get(conn_id.as_str()).copied())
            .or_else(|| {
                let resolved = resolved.as_ref()?;
                kept_hosts.iter().find(|kept| kept.key == resolved.key)
            });
        if let Some(kept) = kept {
            shown.insert(&kept.key);
        }
        let source = kept.cloned().or(resolved);
        let label = source
            .as_ref()
            .map(|source| source.label.clone())
            .unwrap_or_else(|| monitored_host_fallback_label(host));
        let address = monitored_host_address(host).filter(|address| *address != label);
        rows.push(MonitorRow {
            id: host.id.clone(),
            address,
            color: source.as_ref().and_then(|source| source.color.clone()),
            local,
            host: Some(host.clone()),
            kept: kept.is_some(),
            kept_state: kept.and_then(|kept| kept_states.get(&kept.key).cloned()),
            reading: readings.get(&host.id).cloned().unwrap_or_default(),
            pinned: local,
            source,
            label,
        });
    }
    for host in kept_hosts {
        if shown.contains(host.key.as_str()) {
            continue;
        }
        rows.push(MonitorRow {
            id: format!("kept:{}", host.key),
            label: host.label.clone(),
            color: host.color.clone(),
            source: Some(host.clone()),
            kept: true,
            kept_state: kept_states.get(&host.key).cloned(),
            ..MonitorRow::default()
        });
    }
    rows
}

/// Lower-cased `filter` against a row's name, address and what the host calls itself.
pub fn monitor_row_matches(row: &MonitorRow, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let sample = row.reading.view.as_ref().map(|view| &view.sample);
    [
        Some(row.label.as_str()),
        row.address.as_deref(),
        row.host.as_ref().and_then(|host| host.target.as_deref()),
        sample.and_then(|sample| sample.hostname.as_deref()),
        sample.and_then(|sample| sample.os.as_deref()),
    ]
    .into_iter()
    .flatten()
    .any(|value| value.to_lowercase().contains(filter))
}

/// Connections the backend should read although no command ran on them yet, sorted.
pub fn forced_connections(rows: &[MonitorRow], asked: &HashSet<String>) -> Vec<String> {
    let mut forced = BTreeSet::new();
    for row in rows {
        let Some(host) = &row.host else {
            continue;
        };
        // A kept host was asked for by name, as was a row the user told to read anyway.
        if row.kept || asked.contains(&row.id) {
            forced.extend(host.conn_ids.iter().cloned());
        }
    }
    forced.into_iter().collect()
}

/// How a note reads: plain, or in the colour of a warning or an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTone {
    Warning,
    Error,
}

/// What the button beside a note does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteAction {
    /// "Read anyway": read a host on which no command has run yet.
    Read,
    /// "Try again": ask a host again that could not be read.
    Retry,
    /// "Connect": dial a kept host now, and ask whatever its login needs.
    Connect,
}

/// Why a row has no numbers, and what the user can do about it (`RowNote`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowNote {
    pub text: String,
    /// The longer story, shown when the pointer rests on the note.
    pub detail: Option<&'static str>,
    pub tone: Option<NoteTone>,
    pub busy: bool,
    pub action: Option<NoteAction>,
}

impl RowNote {
    fn busy(text: &str) -> Self {
        Self {
            text: text.into(),
            detail: None,
            tone: None,
            busy: true,
            action: None,
        }
    }
}

/// The note a row shows in place of its numbers, if it has none to show (`rowNote`).
pub fn row_note(row: &MonitorRow) -> Option<RowNote> {
    if row.host.is_none() {
        let state = row.kept_state.as_ref();
        return Some(match state.map(|state| state.status) {
            None | Some(KeptHostStatus::Connecting | KeptHostStatus::Connected) => {
                RowNote::busy("Connecting…")
            }
            Some(KeptHostStatus::SignIn) => RowNote {
                text: "Sign-in needed".into(),
                detail: Some(
                    "Muxus does not ask for passwords, codes or host key answers by itself. Connect asks for them now.",
                ),
                tone: Some(NoteTone::Warning),
                busy: false,
                action: Some(NoteAction::Connect),
            },
            Some(KeptHostStatus::Failed) => RowNote {
                text: format!(
                    "Not connected: {}",
                    state
                        .and_then(|state| state.message.as_deref())
                        .unwrap_or("the connection failed")
                ),
                detail: Some(
                    "Muxus tries again by itself. Connect tries now, and asks for whatever the login needs.",
                ),
                tone: Some(NoteTone::Error),
                busy: false,
                action: Some(NoteAction::Connect),
            },
        });
    }
    let reading = &row.reading;
    if reading.status == MonitorRowStatus::Ok || reading.view.is_some() {
        return None;
    }
    Some(match reading.status {
        MonitorRowStatus::Waiting | MonitorRowStatus::Ok => RowNote::busy("Reading…"),
        MonitorRowStatus::Idle => RowNote {
            text: "Not read: no command has run on this connection yet".into(),
            detail: Some(
                "A reading runs a command on the host, and some network devices drop the whole connection when asked. Muxus therefore only reads hosts whose shell session already ran one. Read anyway asks this host once.",
            ),
            tone: None,
            busy: false,
            action: Some(NoteAction::Read),
        },
        MonitorRowStatus::Unsupported => RowNote {
            text: "No statistics: the host does not run the commands they are read with".into(),
            detail: None,
            tone: None,
            busy: false,
            action: Some(NoteAction::Retry),
        },
        MonitorRowStatus::Error => RowNote {
            text: reading
                .message
                .clone()
                .unwrap_or_else(|| "The last reading failed".into()),
            detail: Some("Muxus tries again by itself."),
            tone: Some(NoteTone::Error),
            busy: false,
            action: None,
        },
    })
}

/// The values of a row are older than its state: the last reading failed (`stale`).
pub fn row_is_stale(row: &MonitorRow) -> bool {
    row.reading.status != MonitorRowStatus::Ok && row.reading.view.is_some()
}
