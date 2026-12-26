//! The host statistics pane without a window: when a host is read again (the "status bar"
//! cases of `tests/unit/client/unfocused-polling.test.ts`, whose polling the pane shares
//! upstream), and what its readings say.

use std::time::Duration;

use muxus_app::features::host_monitor::stats_pane::{
    FIRST_RATE, HostStatsReadings, HostStatsSource, HostStatsState, POLL, RETRY, StatsReading,
    StatsValue, UNFOCUSED_POLL, stats_heading, stats_readings,
};
use muxus_core::api::{
    CpuTime, DiskStats, HostStatsResponse, HostStatsSample, MemoryStats, NetworkStats,
};
use muxus_session::ApiError;
use muxus_session::stats::view::{host_stats_view, timed_sample};

const GIB: u64 = 1024 * 1024 * 1024;

/// A host's answer at `at_ms` on the backend's clock.
fn answer(at_ms: i64) -> Result<HostStatsResponse, ApiError> {
    Ok(HostStatsResponse::Ok {
        sampled_at: at_ms,
        sample: HostStatsSample::default(),
    })
}

// --- when a host is read again -------------------------------------------------------------

#[test]
fn reads_the_host_every_3_seconds_while_the_window_has_focus() {
    let mut readings = HostStatsReadings::default();
    assert_eq!(readings.store(answer(0), true), Some(FIRST_RATE));
    assert_eq!(readings.store(answer(1_000), true), Some(POLL));
    assert_eq!(readings.store(answer(4_000), true), Some(POLL));
    assert_eq!(
        (FIRST_RATE, POLL),
        (Duration::from_secs(1), Duration::from_secs(3))
    );
}

#[test]
fn reads_it_every_15_seconds_while_the_window_is_not_focused() {
    let mut readings = HostStatsReadings::default();
    // The second reading still comes after a second, so rates appear.
    assert_eq!(readings.store(answer(0), false), Some(FIRST_RATE));
    assert_eq!(readings.store(answer(1_000), false), Some(UNFOCUSED_POLL));
    assert_eq!(readings.store(answer(16_000), false), Some(UNFOCUSED_POLL));
    assert_eq!(UNFOCUSED_POLL, Duration::from_secs(15));
    // The window is in front again.
    assert_eq!(readings.store(answer(31_000), true), Some(POLL));
}

#[test]
fn starts_over_after_a_gap_too_long_for_a_rate() {
    let mut readings = HostStatsReadings::default();
    readings.store(answer(0), true);
    readings.store(answer(1_000), true);
    assert_eq!(readings.store(answer(60_000), true), Some(FIRST_RATE));
}

#[test]
fn keeps_the_last_reading_of_a_host_that_fails_and_stops_asking_one_that_cannot_answer() {
    let mut readings = HostStatsReadings::default();
    assert_eq!(readings.state, HostStatsState::Loading);
    assert_eq!(
        readings.store(Err(ApiError::internal("boom")), true),
        Some(RETRY)
    );
    assert!(matches!(&readings.state, HostStatsState::Error(message) if message.contains("boom")));

    readings.store(answer(0), true);
    assert!(matches!(
        readings.state,
        HostStatsState::Ok { stale: false, .. }
    ));
    assert_eq!(
        readings.store(Err(ApiError::internal("boom")), true),
        Some(RETRY)
    );
    assert!(matches!(
        readings.state,
        HostStatsState::Ok { stale: true, .. }
    ));

    let unable = Ok(HostStatsResponse::Unsupported {
        message: "no shell".into(),
    });
    assert_eq!(readings.store(unable, true), None);
    assert_eq!(readings.state, HostStatsState::Unsupported);
}

#[test]
fn reads_this_computer_for_the_local_connection_and_a_host_over_its_own() {
    let local = HostStatsSource::of_connection("local");
    assert_eq!(local, HostStatsSource::Local);
    assert_eq!(local.key(), "local");
    let remote = HostStatsSource::of_connection("c1");
    assert_eq!(remote, HostStatsSource::Ssh("c1".into()));
    assert_eq!(remote.key(), "ssh:c1");
}

// --- what the readings say ---------------------------------------------------------------------

fn sample() -> HostStatsSample {
    HostStatsSample {
        hostname: Some("web-01".into()),
        os: Some("Ubuntu 24.04.1 LTS".into()),
        kernel: Some("Linux 6.8.0-45-generic".into()),
        uptime_seconds: Some(1000.0),
        cpu_time: Some(CpuTime {
            total: 1000.0,
            idle: 800.0,
        }),
        cores: Some(4),
        load_average: Some([0.5, 0.25, 0.1]),
        memory: Some(MemoryStats {
            total_bytes: 8 * GIB,
            available_bytes: 6 * GIB,
            swap_total_bytes: Some(2 * GIB),
            swap_free_bytes: Some(GIB),
        }),
        network: Some(NetworkStats {
            interface: "eth0".into(),
            received_bytes: 1_000_000,
            sent_bytes: 500_000,
        }),
        users: Some(vec!["alice".into(), "alice".into(), "bob".into()]),
        disk: Some(DiskStats {
            mount: "/".into(),
            total_bytes: 100 * GIB,
            used_bytes: 90 * GIB,
            available_bytes: 10 * GIB,
        }),
        ..HostStatsSample::default()
    }
}

/// The same host ten seconds later.
fn later() -> HostStatsSample {
    HostStatsSample {
        uptime_seconds: Some(1010.0),
        cpu_time: Some(CpuTime {
            total: 1400.0,
            idle: 1100.0,
        }),
        network: Some(NetworkStats {
            interface: "eth0".into(),
            received_bytes: 1_020_480,
            sent_bytes: 505_120,
        }),
        ..sample()
    }
}

fn readings(sample: HostStatsSample, previous: Option<HostStatsSample>) -> Vec<StatsReading> {
    let previous = previous.map(|previous| timed_sample(previous, 0));
    stats_readings(&host_stats_view(
        &timed_sample(sample, 0),
        previous.as_ref(),
    ))
}

fn text(value: &str) -> StatsValue {
    StatsValue::Text(value.into())
}

#[test]
fn lists_a_hosts_readings_with_the_figures_behind_them() {
    let readings = readings(later(), Some(sample()));
    let labels: Vec<&str> = readings.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(
        labels,
        ["CPU", "Memory", "Disk /", "Network", "Uptime", "Logged in"]
    );
    let detail = |index: usize| readings[index].detail.as_deref();

    assert_eq!(readings[0].value, text("25%"));
    assert_eq!(readings[0].meter, Some(0.25));
    assert_eq!(detail(0), Some("4 cores · Load 0.50 0.25 0.10"));

    assert_eq!(readings[1].value, text("2 GB of 8 GB"));
    assert_eq!(readings[1].meter, Some(0.25));
    assert_eq!(detail(1), Some("6 GB available · Swap 1 GB of 2 GB"));

    // Like df: the share of what users can have.
    assert_eq!(readings[2].value, text("90 GB of 100 GB"));
    assert_eq!(readings[2].meter, Some(0.9));
    assert_eq!(detail(2), Some("10 GB free"));

    assert_eq!(
        readings[3].value,
        StatsValue::Traffic {
            received: "2 KB/s".into(),
            sent: "512 B/s".into()
        }
    );
    assert_eq!((readings[3].meter, detail(3)), (None, Some("eth0")));

    assert_eq!(readings[4].value, text("16m"));
    assert_eq!((readings[4].meter, detail(4)), (None, None));

    assert_eq!(readings[5].value, text("3"));
    assert_eq!(detail(5), Some("alice (2), bob"));
}

#[test]
fn waits_for_a_second_reading_before_it_gives_rates() {
    let readings = readings(sample(), None);
    assert_eq!(readings[0].value, text("…"));
    assert_eq!(readings[0].meter, Some(0.));
    assert_eq!(
        readings[3].value,
        StatsValue::Traffic {
            received: "…".into(),
            sent: "…".into()
        }
    );
}

#[test]
fn lets_the_load_stand_in_where_a_host_has_no_cpu_counters_and_leaves_out_what_it_does_not_report()
{
    let readings = readings(
        HostStatsSample {
            cores: Some(1),
            load_average: Some([1.234, 1.0, 0.5]),
            users: Some(Vec::new()),
            ..HostStatsSample::default()
        },
        None,
    );
    assert_eq!(readings.len(), 2);
    assert_eq!(readings[0].label, "Load");
    assert_eq!(readings[0].value, text("1.23"));
    assert_eq!(readings[0].meter, None);
    assert_eq!(
        readings[0].detail.as_deref(),
        Some("1 core · Load 1.23 1.00 0.50")
    );
    assert_eq!(readings[1].label, "Logged in");
    assert_eq!(
        (readings[1].value.clone(), readings[1].detail.clone()),
        (text("0"), None)
    );

    // No swap, no line about it.
    let no_swap = self::readings(
        HostStatsSample {
            memory: Some(MemoryStats {
                total_bytes: 8 * GIB,
                available_bytes: 6 * GIB,
                swap_total_bytes: Some(0),
                swap_free_bytes: Some(0),
            }),
            ..HostStatsSample::default()
        },
        None,
    );
    assert_eq!(no_swap[0].detail.as_deref(), Some("6 GB available"));
}

#[test]
fn names_the_host_over_its_readings_and_what_it_runs() {
    assert_eq!(
        stats_heading(&sample()),
        Some((
            "web-01".into(),
            Some("Ubuntu 24.04.1 LTS · Linux 6.8.0-45-generic".into())
        ))
    );
    // A host that does not say its name is called by its system.
    let unnamed = HostStatsSample {
        hostname: None,
        ..sample()
    };
    assert_eq!(
        stats_heading(&unnamed),
        Some((
            "Ubuntu 24.04.1 LTS".into(),
            Some("Linux 6.8.0-45-generic".into())
        ))
    );
    assert_eq!(stats_heading(&HostStatsSample::default()), None);
}
