//! The host monitor (`shared/src/host-monitor.ts`): one stream over which the backend pushes
//! statistics of this computer and of every host Muxus is connected to. Readings ride the
//! connections that already exist; the backend dials nothing for it.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::api::HostStatsSample;

/// How often a host can be read, in milliseconds.
pub const HOST_MONITOR_INTERVALS_MS: [u64; 5] = [2_000, 5_000, 10_000, 30_000, 60_000];
pub const DEFAULT_HOST_MONITOR_INTERVAL_MS: u64 = 5_000;

/// The row of the computer running Muxus.
pub const LOCAL_MONITOR_HOST_ID: &str = "local";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitoredHostKind {
    Local,
    Ssh,
}

/// One row of the monitor: this computer, or a host behind live connections.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoredHost {
    /// The same for a host across reconnects, while Muxus runs.
    pub id: String,
    pub kind: MonitoredHostKind,
    /// Live connections to the host, oldest first; empty for this computer.
    pub conn_ids: Vec<String>,
    /// What was dialed: a config alias or an ad-hoc "[user@]host[:port]".
    pub target: Option<String>,
    /// The saved host, when the connection belongs to one.
    pub profile_id: Option<String>,
    /// False when the connection ignores ~/.ssh/config.
    pub use_config: Option<bool>,
    /// Resolved address, port and user; absent for system OpenSSH sessions.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// The session runs the computer's `ssh` program.
    pub system_open_ssh: Option<bool>,
}

impl MonitoredHost {
    /// The row of this computer.
    pub fn local() -> Self {
        Self {
            id: LOCAL_MONITOR_HOST_ID.into(),
            kind: MonitoredHostKind::Local,
            conn_ids: Vec::new(),
            target: None,
            profile_id: None,
            use_config: None,
            host: None,
            port: None,
            user: None,
            system_open_ssh: None,
        }
    }
}

/// How a monitor window wants hosts read (`op: 'watch'`).
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMonitorWatch {
    pub interval_ms: f64,
    /// Ask hosts with nvidia-smi for their GPUs as well.
    pub gpu: Option<bool>,
    /// Connections to read although no command ran on them yet: the ones the user asked for by
    /// name.
    pub force: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum HostMonitorClientMessage {
    Watch(HostMonitorWatch),
    /// Ask a host again that was given up on.
    Retry {
        id: String,
    },
}

/// Why a host has no reading. `Idle`: not asked, because nothing shows that it runs commands.
/// `Unsupported`: asked, and no POSIX shell answered. `Error`: the last reading failed and is
/// tried again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitoredHostState {
    Idle,
    Unsupported,
    Error,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum HostMonitorServerMessage {
    Hosts {
        hosts: Vec<MonitoredHost>,
    },
    #[serde(rename_all = "camelCase")]
    Sample {
        id: String,
        /// Backend clock at the reading, for rates when the host reports no uptime.
        sampled_at: i64,
        sample: HostStatsSample,
        /// How long the host took to start answering, in milliseconds.
        latency_ms: Option<u64>,
    },
    State {
        id: String,
        state: MonitoredHostState,
        message: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn speaks_the_typescript_messages() {
        let watch: HostMonitorClientMessage =
            serde_json::from_value(json!({ "op": "watch", "intervalMs": 5000, "force": ["c1"] }))
                .unwrap();
        assert_eq!(
            watch,
            HostMonitorClientMessage::Watch(HostMonitorWatch {
                interval_ms: 5000.0,
                gpu: None,
                force: Some(vec!["c1".into()]),
            })
        );
        let state = HostMonitorServerMessage::State {
            id: "local".into(),
            state: MonitoredHostState::Idle,
            message: None,
        };
        assert_eq!(
            serde_json::to_value(state).unwrap(),
            json!({ "op": "state", "id": "local", "state": "idle" })
        );
        assert_eq!(
            serde_json::to_value(MonitoredHost::local()).unwrap(),
            json!({ "id": "local", "kind": "local", "connIds": [] })
        );
        let sample = HostMonitorServerMessage::Sample {
            id: "local".into(),
            sampled_at: 7,
            sample: HostStatsSample::default(),
            latency_ms: Some(12),
        };
        assert_eq!(
            serde_json::to_value(sample).unwrap(),
            json!({ "op": "sample", "id": "local", "sampledAt": 7, "sample": {}, "latencyMs": 12 })
        );
    }
}
