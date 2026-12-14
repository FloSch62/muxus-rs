//! The monitor's rows (`client/src/host-monitor-rows.ts`, and the host names of
//! `host-monitor.ts`): every host the backend reads, named the way the sidebar names it, then
//! the kept hosts that have no connection yet.

use std::collections::{BTreeSet, HashMap, HashSet};

use muxus_core::host_monitor::{MonitoredHost, MonitoredHostKind};

use super::columns::{MonitorReading, SortableMonitorRow};
use super::keep::KeptHostState;
use crate::features::environments::model::EnvironmentHost;

/// A row's host as shown when no saved host or tab names it.
pub fn monitored_host_fallback_label(host: &MonitoredHost) -> String {
    if host.kind == MonitoredHostKind::Local {
        return "This computer".into();
    }
    host.target
        .clone()
        .or_else(|| host.host.clone())
        .unwrap_or_else(|| host.id.clone())
}

/// `deploy@10.0.0.4:2222`, with the port only when it is not 22.
pub fn monitored_host_address(host: &MonitoredHost) -> Option<String> {
    if host.kind == MonitoredHostKind::Local {
        return None;
    }
    let name = host.host.as_deref().filter(|name| !name.is_empty())?;
    let address = if name.contains(':') {
        format!("[{name}]")
    } else {
        name.to_owned()
    };
    let user = host
        .user
        .as_deref()
        .filter(|user| !user.is_empty())
        .map(|user| format!("{user}@"))
        .unwrap_or_default();
    let port = host
        .port
        .filter(|port| *port != 0 && *port != 22)
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    Some(format!("{user}{address}{port}"))
}

/// One line of the monitor: a connected host, or one the monitor is still connecting to.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorRow {
    pub id: String,
    pub label: String,
    /// `user@address`, shown dimmed beside the name when it says more than the name.
    pub address: Option<String>,
    pub color: Option<String>,
    /// This computer.
    pub local: bool,
    /// The backend's row; `None` while a kept host has no connection yet.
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

pub struct MonitorRowsInput<'a, R> {
    pub hosts: &'a [MonitoredHost],
    pub readings: &'a HashMap<String, MonitorReading>,
    /// The keep-connected list, resolved to hosts that still exist.
    pub kept_hosts: &'a [EnvironmentHost],
    pub kept_states: &'a HashMap<String, KeptHostState>,
    /// The sidebar host or ad-hoc target a connection was dialed for.
    pub resolve: R,
}

/// The monitor's rows: every host the backend reads, named the way the sidebar names it, then
/// the kept hosts that have no connection yet.
pub fn build_monitor_rows<R>(input: MonitorRowsInput<'_, R>) -> Vec<MonitorRow>
where
    R: Fn(&MonitoredHost) -> Option<EnvironmentHost>,
{
    let MonitorRowsInput {
        hosts,
        readings,
        kept_hosts,
        kept_states,
        resolve,
    } = input;
    let kept_by_key = |key: &str| kept_hosts.iter().find(|host| host.key == key);
    let kept_by_conn = |conn_id: &str| {
        kept_hosts.iter().find(|host| {
            kept_states
                .get(&host.key)
                .and_then(|state| state.conn_id.as_deref())
                .is_some_and(|id| !id.is_empty() && id == conn_id)
        })
    };
    let mut shown: HashSet<&str> = HashSet::new();
    let mut rows = Vec::new();
    for host in hosts {
        let local = host.kind == MonitoredHostKind::Local;
        let resolved = if local { None } else { resolve(host) };
        // The connection the monitor dialed names its host for certain; a session's
        // connection is matched to a sidebar host by what was dialed.
        let kept = host
            .conn_ids
            .iter()
            .find_map(|conn_id| kept_by_conn(conn_id))
            .or_else(|| resolved.as_ref().and_then(|host| kept_by_key(&host.key)));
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
            label,
            address,
            color: source
                .as_ref()
                .and_then(|source| source.color.clone())
                .filter(|color| !color.is_empty()),
            local,
            host: Some(host.clone()),
            kept: kept.is_some(),
            kept_state: kept.and_then(|kept| kept_states.get(&kept.key).cloned()),
            source,
            reading: readings.get(&host.id).cloned().unwrap_or_default(),
            pinned: local,
        });
    }
    for host in kept_hosts {
        if shown.contains(host.key.as_str()) {
            continue;
        }
        rows.push(MonitorRow {
            id: format!("kept:{}", host.key),
            label: host.label.clone(),
            address: None,
            color: host.color.clone().filter(|color| !color.is_empty()),
            local: false,
            host: None,
            source: Some(host.clone()),
            kept: true,
            kept_state: kept_states.get(&host.key).cloned(),
            reading: MonitorReading::WAITING,
            pinned: false,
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

/// Connections the backend should read although no command ran on them yet.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::host_monitor::columns::{MonitorRowStatus, MonitorView};
    use crate::features::host_monitor::keep::KeptHostStatus;
    use crate::model::SshProfile;
    use muxus_core::api::HostStatsSample;

    fn ssh_host(
        id: &str,
        conn_ids: &[&str],
        target: &str,
        host: &str,
        user: &str,
    ) -> MonitoredHost {
        MonitoredHost {
            id: id.into(),
            kind: MonitoredHostKind::Ssh,
            conn_ids: conn_ids.iter().map(|id| (*id).into()).collect(),
            target: Some(target.into()),
            host: Some(host.into()),
            port: Some(22),
            user: Some(user.into()),
            ..MonitoredHost::local()
        }
    }

    fn web() -> MonitoredHost {
        ssh_host(
            "ssh::deploy@10.0.0.4:22",
            &["c1", "c2"],
            "web-01",
            "10.0.0.4",
            "deploy",
        )
    }

    fn adhoc() -> MonitoredHost {
        ssh_host(
            "ssh::root@192.0.2.9:22",
            &["c7"],
            "root@192.0.2.9",
            "192.0.2.9",
            "root",
        )
    }

    fn web_host() -> EnvironmentHost {
        EnvironmentHost {
            key: "ssh:web-01".into(),
            label: "Web 01".into(),
            color: Some("#3b82f6".into()),
            profile: Some(SshProfile::new("web-01")),
            ..EnvironmentHost::default()
        }
    }

    fn build_host() -> EnvironmentHost {
        EnvironmentHost {
            key: "ssh:build-01".into(),
            label: "build-01".into(),
            profile: Some(SshProfile::new("build-01")),
            ..EnvironmentHost::default()
        }
    }

    /// Sidebar hosts by what was dialed, the way the view resolves them.
    fn resolve(host: &MonitoredHost) -> Option<EnvironmentHost> {
        (host.target.as_deref() == Some("web-01")).then(web_host)
    }

    fn ok() -> MonitorReading {
        MonitorReading {
            view: Some(MonitorView::of(HostStatsSample {
                hostname: Some("web-01.internal".into()),
                os: Some("Debian 12".into()),
                ..HostStatsSample::default()
            })),
            ..MonitorReading::with_status(MonitorRowStatus::Ok)
        }
    }

    fn state(status: KeptHostStatus, conn_id: Option<&str>) -> KeptHostState {
        KeptHostState {
            conn_id: conn_id.map(Into::into),
            ..KeptHostState::new(status)
        }
    }

    fn rows(
        hosts: &[MonitoredHost],
        readings: &[(&str, MonitorReading)],
        kept_hosts: &[EnvironmentHost],
        kept_states: &[(&str, KeptHostState)],
    ) -> Vec<MonitorRow> {
        let readings = readings
            .iter()
            .map(|(id, reading)| ((*id).to_owned(), reading.clone()))
            .collect();
        let kept_states = kept_states
            .iter()
            .map(|(key, state)| ((*key).to_owned(), state.clone()))
            .collect();
        build_monitor_rows(MonitorRowsInput {
            hosts,
            readings: &readings,
            kept_hosts,
            kept_states: &kept_states,
            resolve,
        })
    }

    #[test]
    fn names_a_connected_host_the_way_the_sidebar_does_and_keeps_this_computer_on_top() {
        let web = web();
        let rows = rows(
            &[MonitoredHost::local(), web.clone()],
            &[(&web.id, ok())],
            &[],
            &[],
        );
        assert_eq!(rows.len(), 2);
        let local = &rows[0];
        assert_eq!(local.id, "local");
        assert_eq!(local.label, "This computer");
        assert!(local.local && local.pinned && !local.kept);
        assert_eq!(local.reading.status, MonitorRowStatus::Waiting);
        let row = &rows[1];
        assert_eq!(row.id, web.id);
        assert_eq!(row.label, "Web 01");
        assert_eq!(row.address.as_deref(), Some("deploy@10.0.0.4"));
        assert_eq!(row.color.as_deref(), Some("#3b82f6"));
        assert!(!row.kept);
        assert_eq!(row.source, Some(web_host()));
        assert_eq!(row.reading, ok());
    }

    #[test]
    fn shows_an_ad_hoc_target_under_what_was_dialed_without_repeating_it_as_its_address() {
        let rows = rows(&[adhoc()], &[], &[], &[]);
        assert_eq!(rows[0].label, "root@192.0.2.9");
        assert!(!rows[0].kept);
        assert_eq!(rows[0].address, None);
        assert_eq!(rows[0].source, None);
    }

    #[test]
    fn gives_a_kept_host_a_row_before_it_has_a_connection() {
        let sign_in = KeptHostState {
            message: Some("Sign-in needed".into()),
            ..state(KeptHostStatus::SignIn, None)
        };
        let rows = rows(
            &[MonitoredHost::local()],
            &[],
            &[build_host()],
            &[("ssh:build-01", sign_in)],
        );
        let row = &rows[1];
        assert_eq!(row.id, "kept:ssh:build-01");
        assert_eq!(row.label, "build-01");
        assert!(row.kept);
        assert_eq!(
            row.kept_state.as_ref().map(|state| state.status),
            Some(KeptHostStatus::SignIn)
        );
        assert_eq!(row.reading.status, MonitorRowStatus::Waiting);
        assert_eq!(row.host, None);
    }

    #[test]
    fn marks_the_row_of_the_connection_the_monitor_itself_holds_as_kept_once() {
        let held = MonitoredHost {
            target: Some("build-01".into()),
            conn_ids: vec!["c9".into()],
            ..adhoc()
        };
        let rows = rows(
            &[MonitoredHost::local(), held],
            &[],
            &[build_host()],
            &[("ssh:build-01", state(KeptHostStatus::Connected, Some("c9")))],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].label, "build-01");
        assert!(rows[1].kept);
        assert_eq!(rows[1].source, Some(build_host()));
        assert_eq!(
            rows[1].kept_state.as_ref().map(|state| state.status),
            Some(KeptHostStatus::Connected)
        );
    }

    #[test]
    fn marks_a_host_kept_that_a_session_already_connected_while_the_monitors_own_dial_is_on_its_way()
     {
        let rows = rows(
            &[web()],
            &[],
            &[web_host()],
            &[("ssh:web-01", state(KeptHostStatus::Connecting, None))],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, web().id);
        assert!(rows[0].kept);
    }

    #[test]
    fn filters_by_name_address_and_what_the_host_calls_itself() {
        let web = web();
        let rows = rows(std::slice::from_ref(&web), &[(&web.id, ok())], &[], &[]);
        for filter in ["", "web 01", "10.0.0", "internal", "debian", "web-01"] {
            assert!(monitor_row_matches(&rows[0], filter), "{filter}");
        }
        assert!(!monitor_row_matches(&rows[0], "db"));
    }

    #[test]
    fn asks_for_kept_hosts_and_for_rows_the_user_told_to_read_over_every_connection_they_have() {
        let rows = rows(
            &[MonitoredHost::local(), web(), adhoc()],
            &[],
            &[web_host()],
            &[("ssh:web-01", state(KeptHostStatus::Connected, Some("c2")))],
        );
        assert_eq!(forced_connections(&rows, &HashSet::new()), ["c1", "c2"]);
        assert_eq!(
            forced_connections(&rows, &HashSet::from([adhoc().id])),
            ["c1", "c2", "c7"]
        );
    }

    #[test]
    fn asks_for_nothing_by_default() {
        let rows = rows(&[MonitoredHost::local(), web(), adhoc()], &[], &[], &[]);
        assert!(forced_connections(&rows, &HashSet::new()).is_empty());
    }

    fn named() -> MonitoredHost {
        MonitoredHost {
            id: "x".into(),
            conn_ids: vec!["c1".into()],
            target: Some("admin@10.0.0.9:2222".into()),
            port: Some(2222),
            ..ssh_host("x", &[], "", "10.0.0.9", "admin")
        }
    }

    #[test]
    fn falls_back_to_what_was_dialed() {
        assert_eq!(
            monitored_host_fallback_label(&named()),
            "admin@10.0.0.9:2222"
        );
        assert_eq!(
            monitored_host_fallback_label(&MonitoredHost::local()),
            "This computer"
        );
    }

    #[test]
    fn writes_the_address_with_its_port_only_when_that_is_not_22() {
        let host = named();
        assert_eq!(
            monitored_host_address(&host).as_deref(),
            Some("admin@10.0.0.9:2222")
        );
        let default_port = MonitoredHost {
            port: Some(22),
            ..host.clone()
        };
        assert_eq!(
            monitored_host_address(&default_port).as_deref(),
            Some("admin@10.0.0.9")
        );
        let ipv6 = MonitoredHost {
            host: Some("fe80::1".into()),
            ..default_port
        };
        assert_eq!(
            monitored_host_address(&ipv6).as_deref(),
            Some("admin@[fe80::1]")
        );
        assert_eq!(monitored_host_address(&MonitoredHost::local()), None);
    }
}
