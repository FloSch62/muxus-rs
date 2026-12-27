//! What the monitor knows of its hosts, from the backend's stream
//! (`client/src/api/host-monitor.ts`): the roster and each host's latest reading.

use std::collections::HashMap;
use std::sync::Arc;

use muxus_core::host_monitor::{HostMonitorServerMessage, MonitoredHost, MonitoredHostState};
use muxus_session::stats::view::{TimedSample, timed_sample};

use super::model::{MonitorReading, MonitorRowStatus, monitor_view};

/// Rates need two readings close together; older ones describe another moment.
const MIN_RATE_GAP_SECONDS: f64 = 30.0;

/// The monitor's rows as the backend last described them. They outlive the stream, so a
/// monitor shown again has its last values at once.
#[derive(Debug, Default)]
pub struct MonitorStore {
    /// The stream is up; readings arrive.
    pub live: bool,
    /// Every host Muxus is connected to, this computer first.
    pub hosts: Vec<MonitoredHost>,
    pub readings: HashMap<String, MonitorReading>,
    /// The last reading of each host, for the rates of the next.
    latest: HashMap<String, TimedSample>,
}

impl MonitorStore {
    /// Take in a message of the stream. `interval_ms` is what the stream was asked to
    /// read at, and `now_ms` this computer's clock.
    pub fn receive(&mut self, message: HostMonitorServerMessage, interval_ms: u32, now_ms: i64) {
        match message {
            HostMonitorServerMessage::Hosts { hosts } => {
                let present = |id: &String| hosts.iter().any(|host| &host.id == id);
                self.latest.retain(|id, _| present(id));
                self.readings.retain(|id, _| present(id));
                self.hosts = hosts;
            }
            HostMonitorServerMessage::Sample {
                id,
                sampled_at,
                sample,
                latency_ms,
            } => {
                let current = timed_sample(sample, sampled_at);
                let max_gap = MIN_RATE_GAP_SECONDS.max(f64::from(interval_ms) / 1000.0 * 3.0);
                let previous = self
                    .latest
                    .get(&id)
                    .filter(|before| current.at - before.at <= max_gap);
                let view = monitor_view(&current, previous);
                self.latest.insert(id.clone(), current);
                self.readings.insert(
                    id,
                    MonitorReading {
                        status: MonitorRowStatus::Ok,
                        message: None,
                        view: Some(Arc::new(view)),
                        latency_ms,
                        sampled_at: Some(now_ms),
                    },
                );
            }
            HostMonitorServerMessage::State { id, state, message } => {
                // A reading that failed leaves the last values on screen, marked as old.
                let kept = self
                    .readings
                    .get(&id)
                    .filter(|known| state == MonitoredHostState::Error && known.view.is_some());
                let reading = MonitorReading {
                    status: state.into(),
                    message: message.filter(|message| !message.is_empty()),
                    view: kept.and_then(|known| known.view.clone()),
                    latency_ms: kept.and_then(|known| known.latency_ms),
                    sampled_at: kept.and_then(|known| known.sampled_at),
                };
                self.readings.insert(id, reading);
            }
        }
    }

    /// A host is asked again that the backend gave up on: it waits for its reading.
    pub fn retry(&mut self, id: &str) {
        self.readings
            .insert(id.to_string(), MonitorReading::default());
    }
}
