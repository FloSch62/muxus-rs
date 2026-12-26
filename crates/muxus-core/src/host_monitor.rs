//! The host monitor (`shared/src/host-monitor.ts`): one stream over which the
//! backend pushes statistics of this computer and of every host Muxus is
//! connected to. Readings ride the connections that already exist; the backend
//! dials nothing for it.
//!
//! In the TypeScript the stream is the `/ws/host-monitor` socket; in Rust it is
//! `muxus_session::Backend::open_host_monitor`, speaking the same messages.

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

use crate::api::HostStatsSample;

/// How often a host can be read, in milliseconds.
pub const HOST_MONITOR_INTERVALS_MS: [u32; 5] = [2_000, 5_000, 10_000, 30_000, 60_000];
pub const DEFAULT_HOST_MONITOR_INTERVAL_MS: u32 = 5_000;

/// The row of the computer running Muxus.
pub const LOCAL_MONITOR_HOST_ID: &str = "local";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

    pub fn is_local(&self) -> bool {
        self.kind == MonitoredHostKind::Local
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum HostMonitorClientMessage {
    #[serde(rename_all = "camelCase")]
    Watch {
        interval_ms: f64,
        /// Ask hosts with nvidia-smi for their GPUs as well.
        gpu: Option<bool>,
        /// Connections to read although no command ran on them yet: the ones
        /// the user asked for by name.
        force: Option<Vec<String>>,
    },
    /// Ask a host again that was given up on.
    Retry { id: String },
}

/// Why a host has no reading. `Idle`: not asked, because nothing shows that it
/// runs commands. `Unsupported`: asked, and no POSIX shell answered. `Error`:
/// the last reading failed and is tried again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
    use serde_json::json;

    use super::*;

    #[test]
    fn messages_have_the_json_of_the_typescript_build() {
        let watch: HostMonitorClientMessage =
            serde_json::from_value(json!({ "op": "watch", "intervalMs": 5000, "force": ["c1"] }))
                .unwrap();
        assert_eq!(
            watch,
            HostMonitorClientMessage::Watch {
                interval_ms: 5000.,
                gpu: None,
                force: Some(vec!["c1".into()]),
            }
        );
        assert_eq!(
            serde_json::to_value(HostMonitorClientMessage::Retry { id: "local".into() }).unwrap(),
            json!({ "op": "retry", "id": "local" })
        );
        assert_eq!(
            serde_json::to_value(HostMonitorServerMessage::Hosts {
                hosts: vec![
                    MonitoredHost::local(),
                    MonitoredHost {
                        id: "ssh:p-db:deploy@db-01.example.net:22".into(),
                        kind: MonitoredHostKind::Ssh,
                        conn_ids: vec!["c2".into()],
                        target: Some("db-01".into()),
                        profile_id: Some("p-db".into()),
                        use_config: Some(false),
                        host: Some("db-01.example.net".into()),
                        port: Some(22),
                        user: Some("deploy".into()),
                        system_open_ssh: None,
                    },
                ],
            })
            .unwrap(),
            json!({
                "op": "hosts",
                "hosts": [
                    { "id": "local", "kind": "local", "connIds": [] },
                    {
                        "id": "ssh:p-db:deploy@db-01.example.net:22",
                        "kind": "ssh",
                        "connIds": ["c2"],
                        "target": "db-01",
                        "profileId": "p-db",
                        "useConfig": false,
                        "host": "db-01.example.net",
                        "port": 22,
                        "user": "deploy",
                    },
                ],
            })
        );
        assert_eq!(
            serde_json::to_value(HostMonitorServerMessage::Sample {
                id: "local".into(),
                sampled_at: 17,
                sample: HostStatsSample {
                    hostname: Some("laptop".into()),
                    ..HostStatsSample::default()
                },
                latency_ms: Some(12),
            })
            .unwrap(),
            json!({ "op": "sample", "id": "local", "sampledAt": 17, "sample": { "hostname": "laptop" }, "latencyMs": 12 })
        );
        assert_eq!(
            serde_json::to_value(HostMonitorServerMessage::State {
                id: "x".into(),
                state: MonitoredHostState::Idle,
                message: None,
            })
            .unwrap(),
            json!({ "op": "state", "id": "x", "state": "idle" })
        );
    }
}
