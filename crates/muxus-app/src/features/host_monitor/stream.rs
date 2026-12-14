//! The monitor's end of the backend's stream (`client/src/api/host-monitor.ts`): what to ask
//! for, and the rows as the backend last described them. The rows outlive the stream, so a
//! monitor shown again has its last values at once.

use std::collections::HashMap;

use muxus_core::host_monitor::{
    HostMonitorServerMessage, HostMonitorWatch, MonitoredHost, MonitoredHostState,
};
use muxus_session::stats::view::{TimedSample, timed_sample};
use muxus_store::prefs::state::MonitorColumn;

use super::columns::{MonitorReading, MonitorRowStatus, monitor_view};

/// Rates need two readings close together; older ones describe another moment.
const MIN_RATE_GAP_SECONDS: f64 = 30.;

/// What the monitor asks the backend for while it is on screen, and `None` while it is not:
/// a hidden monitor reads no host.
pub fn monitor_watch(
    shown: bool,
    interval_ms: f64,
    columns: &[MonitorColumn],
    force: Vec<String>,
) -> Option<HostMonitorWatch> {
    shown.then(|| HostMonitorWatch {
        interval_ms,
        gpu: Some(columns.contains(&MonitorColumn::Gpu)),
        force: Some(force),
    })
}

/// The hosts and readings the backend sent.
#[derive(Debug, Default)]
pub struct MonitorStream {
    /// The stream is up; readings arrive.
    pub live: bool,
    /// Every host Muxus is connected to, this computer first.
    pub hosts: Vec<MonitoredHost>,
    pub readings: HashMap<String, MonitorReading>,
    /// The last reading of each host, for the rates of the next.
    latest: HashMap<String, TimedSample>,
}

impl MonitorStream {
    /// Take one message in. `interval_ms` is how often hosts are read; `now_ms` this
    /// computer's clock.
    pub fn receive(&mut self, message: HostMonitorServerMessage, interval_ms: f64, now_ms: i64) {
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
                let max_gap = MIN_RATE_GAP_SECONDS.max(interval_ms / 1000. * 3.);
                let previous = self
                    .latest
                    .remove(&id)
                    .filter(|before| current.at - before.at <= max_gap);
                let view = monitor_view(&current, previous.as_ref());
                self.latest.insert(id.clone(), current);
                self.readings.insert(
                    id,
                    MonitorReading {
                        view: Some(view),
                        latency_ms,
                        sampled_at: Some(now_ms),
                        ..MonitorReading::with_status(MonitorRowStatus::Ok)
                    },
                );
            }
            HostMonitorServerMessage::State { id, state, message } => {
                let known = self.readings.remove(&id);
                let mut reading = MonitorReading {
                    message: message.filter(|message| !message.is_empty()),
                    ..MonitorReading::with_status(MonitorRowStatus::Unread(state))
                };
                // A reading that failed leaves the last values on screen, marked as old.
                if state == MonitoredHostState::Error
                    && let Some(known) = known.filter(|known| known.view.is_some())
                {
                    reading.view = known.view;
                    reading.latency_ms = known.latency_ms;
                    reading.sampled_at = known.sampled_at;
                }
                self.readings.insert(id, reading);
            }
        }
    }

    /// The user asked a host again that the backend gave up on.
    pub fn retry(&mut self, id: &str) {
        self.readings.insert(id.to_owned(), MonitorReading::WAITING);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::api::{CpuTime, HostStatsSample};
    use muxus_core::host_monitor::LOCAL_MONITOR_HOST_ID;

    fn sample(total: f64, idle: f64, uptime: f64) -> HostStatsSample {
        HostStatsSample {
            uptime_seconds: Some(uptime),
            cpu_time: Some(CpuTime { total, idle }),
            ..HostStatsSample::default()
        }
    }

    fn reading_of(stream: &MonitorStream) -> &MonitorReading {
        &stream.readings[LOCAL_MONITOR_HOST_ID]
    }

    fn sample_message(sample: HostStatsSample) -> HostMonitorServerMessage {
        HostMonitorServerMessage::Sample {
            id: LOCAL_MONITOR_HOST_ID.into(),
            sampled_at: 0,
            sample,
            latency_ms: Some(12),
        }
    }

    #[test]
    fn asks_for_nothing_while_the_monitor_is_hidden() {
        assert_eq!(
            monitor_watch(false, 5000., &[MonitorColumn::Gpu], vec![]),
            None
        );
        assert_eq!(
            monitor_watch(true, 5000., &[MonitorColumn::Gpu], vec!["c1".into()]),
            Some(HostMonitorWatch {
                interval_ms: 5000.,
                gpu: Some(true),
                force: Some(vec!["c1".into()]),
            })
        );
        assert_eq!(
            monitor_watch(true, 2000., &[MonitorColumn::Cpu], vec![]).and_then(|watch| watch.gpu),
            Some(false)
        );
    }

    #[test]
    fn gives_rates_from_two_readings_close_together() {
        let mut stream = MonitorStream::default();
        stream.receive(sample_message(sample(100., 50., 10.)), 5000., 1);
        assert_eq!(reading_of(&stream).view.as_ref().unwrap().cpu, None);
        stream.receive(sample_message(sample(200., 80., 15.)), 5000., 2);
        let reading = reading_of(&stream);
        assert_eq!(reading.status, MonitorRowStatus::Ok);
        assert_eq!(reading.view.as_ref().unwrap().cpu, Some(0.7));
        assert_eq!(
            (reading.latency_ms, reading.sampled_at),
            (Some(12), Some(2))
        );
        // A minute later the previous reading describes another moment.
        stream.receive(sample_message(sample(300., 90., 75.)), 5000., 3);
        assert_eq!(reading_of(&stream).view.as_ref().unwrap().cpu, None);
        // Read once a minute, three intervals still count as close together.
        stream.receive(sample_message(sample(400., 100., 135.)), 60_000., 4);
        assert!(reading_of(&stream).view.as_ref().unwrap().cpu.is_some());
    }

    #[test]
    fn keeps_the_last_values_of_a_failed_reading_and_drops_hosts_that_left() {
        let mut stream = MonitorStream::default();
        stream.receive(sample_message(sample(100., 50., 10.)), 5000., 1);
        stream.receive(
            HostMonitorServerMessage::State {
                id: LOCAL_MONITOR_HOST_ID.into(),
                state: MonitoredHostState::Error,
                message: Some("timed out".into()),
            },
            5000.,
            2,
        );
        let reading = reading_of(&stream);
        assert_eq!(
            reading.status,
            MonitorRowStatus::Unread(MonitoredHostState::Error)
        );
        assert_eq!(reading.message.as_deref(), Some("timed out"));
        assert!(reading.view.is_some());
        assert_eq!(reading.sampled_at, Some(1));

        stream.receive(
            HostMonitorServerMessage::State {
                id: LOCAL_MONITOR_HOST_ID.into(),
                state: MonitoredHostState::Idle,
                message: None,
            },
            5000.,
            3,
        );
        assert!(reading_of(&stream).view.is_none());

        stream.retry(LOCAL_MONITOR_HOST_ID);
        assert_eq!(*reading_of(&stream), MonitorReading::WAITING);

        stream.receive(HostMonitorServerMessage::Hosts { hosts: vec![] }, 5000., 4);
        assert!(stream.readings.is_empty());
    }
}
