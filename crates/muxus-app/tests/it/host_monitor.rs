//! Ports of `tests/unit/client/host-monitor.test.ts` and `host-monitor-rows.test.ts`,
//! with the stream's store (`client/src/api/host-monitor.ts`), and what the view works
//! out without a window: the note of a row that has no numbers, and the table's columns.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::host_monitor::columns::{
    DEFAULT_MONITOR_COLUMNS, DEFAULT_MONITOR_SORT, MONITOR_COLUMNS, MonitorColumn, MonitorSort,
    MonitorSortKey, next_monitor_sort, with_monitor_column,
};
use muxus_app::features::host_monitor::keep::{
    KeptHostState, KeptHostStatus, kept_host_retry_delay,
};
use muxus_app::features::host_monitor::layout::{Track, scrolled_into_view, table_tracks};
use muxus_app::features::host_monitor::model::{
    MonitorCell, MonitorReading, MonitorRowStatus, MonitorSortValue, MonitorView,
    SortableMonitorRow, format_latency, is_monitor_interval, monitor_cell, monitor_interval_label,
    monitor_sort_value, monitor_view, monitored_host_address, monitored_host_fallback_label,
    sort_monitor_rows,
};
use muxus_app::features::host_monitor::rows::{
    MonitorRow, NoteAction, NoteTone, build_monitor_rows, forced_connections, monitor_row_matches,
    row_is_stale, row_note,
};
use muxus_app::features::host_monitor::stream::MonitorStore;
use muxus_app::model::SshProfile;
use muxus_core::api::{
    CpuTime, DiskIoStats, DiskStats, HostGpuSample, HostStatsSample, MemoryStats, NetworkStats,
};
use muxus_core::host_monitor::{
    HostMonitorServerMessage, MonitoredHost, MonitoredHostKind, MonitoredHostState,
};
use muxus_session::stats::view::timed_sample;
use serde_json::json;

const GIB: u64 = 1024 * 1024 * 1024;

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
        disk_io: Some(DiskIoStats {
            read_bytes: 10_000_000,
            written_bytes: 20_000_000,
        }),
        gpus: None,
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
        disk_io: Some(DiskIoStats {
            read_bytes: 10_102_400,
            written_bytes: 22_048_000,
        }),
        ..sample()
    }
}

fn view(sample: HostStatsSample, previous: Option<HostStatsSample>) -> MonitorView {
    let previous = previous.map(|previous| timed_sample(previous, 0));
    monitor_view(&timed_sample(sample, 0), previous.as_ref())
}

fn reading(
    sample: HostStatsSample,
    previous: Option<HostStatsSample>,
    latency_ms: Option<u64>,
) -> MonitorReading {
    MonitorReading {
        status: MonitorRowStatus::Ok,
        view: Some(Arc::new(view(sample, previous))),
        latency_ms,
        ..MonitorReading::default()
    }
}

fn close(value: Option<f64>, expected: f64) -> bool {
    value.is_some_and(|value| (value - expected).abs() < 1e-6)
}

// --- monitor columns -----------------------------------------------------------

#[test]
fn keeps_columns_and_sorts_as_the_typescript_wrote_them() {
    assert_eq!(
        serde_json::to_value(DEFAULT_MONITOR_COLUMNS).unwrap(),
        json!([
            "latency", "cpu", "load", "memory", "disk", "diskIo", "network"
        ])
    );
    for column in MONITOR_COLUMNS {
        assert_eq!(serde_json::to_value(column).unwrap(), json!(column.id()));
        assert_eq!(MonitorColumn::parse(column.id()), Some(column));
        let sort: MonitorSort =
            serde_json::from_value(json!({ "key": column.id(), "descending": true })).unwrap();
        assert_eq!(sort.key, MonitorSortKey::Column(column));
    }
    assert_eq!(
        serde_json::to_value(DEFAULT_MONITOR_SORT).unwrap(),
        json!({ "key": "host", "descending": false })
    );
    assert!(serde_json::from_value::<Vec<MonitorColumn>>(json!(["cpu", "temperature"])).is_err());
    assert!(
        serde_json::from_value::<MonitorSort>(json!({ "key": "temperature", "descending": true }))
            .is_err()
    );
    assert!(serde_json::from_value::<MonitorSort>(json!({ "key": "cpu" })).is_err());
}

#[test]
fn leaves_the_column_that_costs_every_host_a_moment_off_until_it_is_asked_for() {
    assert!(!DEFAULT_MONITOR_COLUMNS.contains(&MonitorColumn::Gpu));
}

#[test]
fn leaves_the_uptime_off_until_it_is_asked_for_so_the_table_fits_the_default_window() {
    assert!(!DEFAULT_MONITOR_COLUMNS.contains(&MonitorColumn::Uptime));
    assert!(
        with_monitor_column(&DEFAULT_MONITOR_COLUMNS, MonitorColumn::Uptime, true)
            .contains(&MonitorColumn::Uptime)
    );
}

#[test]
fn turns_a_column_on_or_off_without_disturbing_the_table_order() {
    use MonitorColumn::{Cpu, Memory, Uptime};
    assert_eq!(
        with_monitor_column(&[Cpu, Uptime], Memory, true),
        [Cpu, Memory, Uptime]
    );
    assert_eq!(
        with_monitor_column(&[Cpu, Memory, Uptime], Memory, false),
        [Cpu, Uptime]
    );
    assert_eq!(
        with_monitor_column(&[Uptime, Cpu], Cpu, true),
        [Cpu, Uptime]
    );
}

#[test]
fn knows_the_intervals_a_monitor_can_run_at() {
    assert!(is_monitor_interval(5000));
    assert!(!is_monitor_interval(1234));
    assert_eq!(monitor_interval_label(2000), "2 s");
    assert_eq!(monitor_interval_label(60_000), "1 min");
}

// --- rates between two readings ----------------------------------------------------

#[test]
fn adds_disk_rates_to_the_status_bars_cpu_and_network_rates() {
    let view = view(later(), Some(sample()));
    assert!(close(view.cpu, 0.25));
    assert!(close(view.receive_rate, 2048.0));
    assert!(close(view.disk_read_rate, 10_240.0));
    assert!(close(view.disk_write_rate, 204_800.0));
}

#[test]
fn has_no_rates_from_one_reading_or_from_counters_that_went_backwards() {
    assert_eq!(view(sample(), None).disk_read_rate, None);
    let rebooted = view(
        HostStatsSample {
            disk_io: Some(DiskIoStats {
                read_bytes: 5,
                written_bytes: 30_000_000,
            }),
            ..later()
        },
        Some(sample()),
    );
    assert_eq!(rebooted.disk_read_rate, None);
    assert!(rebooted.disk_write_rate.is_some_and(|rate| rate > 0.0));
}

// --- what a cell shows ---------------------------------------------------------------

fn now() -> MonitorReading {
    reading(later(), Some(sample()), Some(42))
}

fn meter(fraction: f64, text: &str, detail: &str) -> MonitorCell {
    MonitorCell::Meter {
        fraction,
        text: text.into(),
        detail: Some(detail.into()),
    }
}

fn text(text: &str, detail: Option<&str>) -> MonitorCell {
    MonitorCell::Text {
        text: text.into(),
        detail: detail.map(str::to_string),
    }
}

#[test]
fn draws_usage_as_a_meter_with_the_amounts_behind_it() {
    let now = now();
    assert_eq!(
        monitor_cell(MonitorColumn::Cpu, &now),
        meter(0.25, "25%", "4 cores")
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Memory, &now),
        meter(0.25, "25%", "2 GB of 8 GB")
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Swap, &now),
        meter(0.5, "50%", "1 GB of 2 GB")
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Disk, &now),
        meter(0.9, "90%", "90 GB of 100 GB on /, 10 GB free")
    );
}

#[test]
fn writes_rates_load_uptime_and_latency_as_text() {
    let now = now();
    assert_eq!(
        monitor_cell(MonitorColumn::Latency, &now),
        text("42 ms", None)
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Load, &now),
        text("0.50", Some("0.50  0.25  0.10 over 1, 5 and 15 minutes"))
    );
    assert_eq!(
        monitor_cell(MonitorColumn::DiskIo, &now),
        text(
            "R 10 KB/s  W 200 KB/s",
            Some("Read and written per second, all disks")
        )
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Network, &now),
        text(
            "↓ 2 KB/s  ↑ 512 B/s",
            Some("Received and sent per second on eth0")
        )
    );
    assert_eq!(monitor_cell(MonitorColumn::Uptime, &now), text("16m", None));
    assert_eq!(
        monitor_cell(MonitorColumn::Users, &now),
        text("3", Some("alice, bob"))
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Os, &now),
        text("Ubuntu 24.04.1 LTS", None)
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Kernel, &now),
        text("Linux 6.8.0-45-generic", None)
    );
}

#[test]
fn shows_nothing_where_nothing_is_known() {
    let first = reading(sample(), None, None);
    for column in [
        MonitorColumn::Cpu,
        MonitorColumn::DiskIo,
        MonitorColumn::Gpu,
        MonitorColumn::Latency,
    ] {
        assert_eq!(monitor_cell(column, &first), MonitorCell::Empty);
    }
    assert_eq!(
        monitor_cell(MonitorColumn::Cpu, &MonitorReading::default()),
        MonitorCell::Empty
    );
}

#[test]
fn says_a_host_has_no_swap_rather_than_leaving_the_cell_blank() {
    let no_swap = reading(
        HostStatsSample {
            memory: Some(MemoryStats {
                total_bytes: GIB,
                available_bytes: GIB,
                swap_total_bytes: Some(0),
                swap_free_bytes: Some(0),
            }),
            ..sample()
        },
        None,
        None,
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Swap, &no_swap),
        text("none", None)
    );
}

#[test]
fn shows_the_busiest_gpu_and_lists_every_card_behind_it() {
    let gpus = reading(
        HostStatsSample {
            gpus: Some(vec![
                HostGpuSample {
                    index: 0,
                    name: Some("RTX 4090".into()),
                    utilization: Some(0.2),
                    memory_used_bytes: Some(2 * GIB),
                    memory_total_bytes: Some(24 * GIB),
                    temperature_celsius: Some(50.0),
                },
                HostGpuSample {
                    index: 1,
                    name: Some("RTX 4090".into()),
                    utilization: Some(0.9),
                    ..HostGpuSample::default()
                },
            ]),
            ..sample()
        },
        None,
        None,
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Gpu, &gpus),
        meter(
            0.9,
            "90%",
            "RTX 4090 · 20% · 2 GB of 24 GB · 50 °C\nRTX 4090 · 90%"
        )
    );
    // Cards the driver tells nothing about are counted.
    let silent = reading(
        HostStatsSample {
            gpus: Some(vec![HostGpuSample {
                index: 3,
                ..HostGpuSample::default()
            }]),
            ..sample()
        },
        None,
        None,
    );
    assert_eq!(
        monitor_cell(MonitorColumn::Gpu, &silent),
        text("1 GPU", Some("GPU 3"))
    );
}

#[test]
fn formats_latency_in_the_unit_that_reads_best() {
    assert_eq!(format_latency(8.4), "8 ms");
    assert_eq!(format_latency(999.0), "999 ms");
    assert_eq!(format_latency(1400.0), "1.4 s");
}

// --- sorting the table -----------------------------------------------------------------

struct Line {
    label: &'static str,
    reading: MonitorReading,
    pinned: bool,
}

impl SortableMonitorRow for Line {
    fn label(&self) -> &str {
        self.label
    }

    fn reading(&self) -> &MonitorReading {
        &self.reading
    }

    fn pinned(&self) -> bool {
        self.pinned
    }
}

fn lines() -> Vec<Line> {
    let busy = HostStatsSample {
        cpu_time: Some(CpuTime {
            total: 2000.0,
            idle: 1000.0,
        }),
        ..later()
    };
    vec![
        Line {
            label: "web-10",
            reading: reading(busy, Some(sample()), Some(30)),
            pinned: false,
        },
        Line {
            label: "web-2",
            reading: reading(later(), Some(sample()), Some(300)),
            pinned: false,
        },
        Line {
            label: "router",
            reading: MonitorReading {
                status: MonitorRowStatus::Idle,
                ..MonitorReading::default()
            },
            pinned: false,
        },
        Line {
            label: "This computer",
            reading: reading(later(), Some(sample()), None),
            pinned: true,
        },
    ]
}

fn sorted(key: MonitorSortKey, descending: bool) -> Vec<&'static str> {
    let mut rows = lines();
    sort_monitor_rows(&mut rows, MonitorSort { key, descending });
    rows.iter().map(|row| row.label).collect()
}

#[test]
fn orders_names_the_way_a_person_would_with_this_computer_first() {
    assert_eq!(
        sorted(MonitorSortKey::Host, false),
        ["This computer", "router", "web-2", "web-10"]
    );
    assert_eq!(
        sorted(MonitorSortKey::Host, true),
        ["This computer", "web-10", "web-2", "router"]
    );
}

#[test]
fn puts_hosts_without_a_value_last_in_either_direction() {
    let latency = MonitorSortKey::Column(MonitorColumn::Latency);
    assert_eq!(
        sorted(latency, true),
        ["This computer", "web-2", "web-10", "router"]
    );
    assert_eq!(
        sorted(latency, false),
        ["This computer", "web-10", "web-2", "router"]
    );
}

#[test]
fn orders_by_the_number_behind_a_cell_not_by_its_text() {
    let cpu = MonitorSortKey::Column(MonitorColumn::Cpu);
    let rows = lines();
    let Some(MonitorSortValue::Number(busy)) = monitor_sort_value(cpu, "web-10", &rows[0].reading)
    else {
        panic!("no number")
    };
    assert!((busy - 0.8).abs() < 1e-9);
    assert_eq!(sorted(cpu, true)[1..], ["web-10", "web-2", "router"]);
}

#[test]
fn starts_a_number_column_with_the_busiest_host_and_a_name_column_from_a_and_turns_around_on_the_second_click()
 {
    let cpu = MonitorSortKey::Column(MonitorColumn::Cpu);
    let os = MonitorSortKey::Column(MonitorColumn::Os);
    let by = |key, descending| MonitorSort { key, descending };
    assert_eq!(
        next_monitor_sort(by(MonitorSortKey::Host, false), cpu),
        by(cpu, true)
    );
    assert_eq!(next_monitor_sort(by(cpu, true), cpu), by(cpu, false));
    assert_eq!(
        next_monitor_sort(by(cpu, true), MonitorSortKey::Host),
        by(MonitorSortKey::Host, false)
    );
    assert_eq!(next_monitor_sort(by(cpu, true), os), by(os, false));
}

// --- naming a host nobody saved -----------------------------------------------------------

fn dialed() -> MonitoredHost {
    MonitoredHost {
        id: "x".into(),
        kind: MonitoredHostKind::Ssh,
        conn_ids: vec!["c1".into()],
        target: Some("admin@10.0.0.9:2222".into()),
        profile_id: None,
        use_config: None,
        host: Some("10.0.0.9".into()),
        port: Some(2222),
        user: Some("admin".into()),
        system_open_ssh: None,
    }
}

#[test]
fn falls_back_to_what_was_dialed() {
    assert_eq!(
        monitored_host_fallback_label(&dialed()),
        "admin@10.0.0.9:2222"
    );
    assert_eq!(
        monitored_host_fallback_label(&MonitoredHost::local()),
        "This computer"
    );
}

#[test]
fn writes_the_address_with_its_port_only_when_that_is_not_22() {
    let address = |host: MonitoredHost| monitored_host_address(&host);
    assert_eq!(address(dialed()).as_deref(), Some("admin@10.0.0.9:2222"));
    assert_eq!(
        address(MonitoredHost {
            port: Some(22),
            ..dialed()
        })
        .as_deref(),
        Some("admin@10.0.0.9")
    );
    assert_eq!(
        address(MonitoredHost {
            host: Some("fe80::1".into()),
            port: Some(22),
            ..dialed()
        })
        .as_deref(),
        Some("admin@[fe80::1]")
    );
    assert_eq!(address(MonitoredHost::local()), None);
}

// --- the monitor's rows --------------------------------------------------------------------

fn web() -> MonitoredHost {
    MonitoredHost {
        id: "ssh::deploy@10.0.0.4:22".into(),
        conn_ids: vec!["c1".into(), "c2".into()],
        target: Some("web-01".into()),
        host: Some("10.0.0.4".into()),
        port: Some(22),
        user: Some("deploy".into()),
        ..dialed()
    }
}

fn ad_hoc() -> MonitoredHost {
    MonitoredHost {
        id: "ssh::root@192.0.2.9:22".into(),
        conn_ids: vec!["c7".into()],
        target: Some("root@192.0.2.9".into()),
        host: Some("192.0.2.9".into()),
        port: Some(22),
        user: Some("root".into()),
        ..dialed()
    }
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

fn read() -> MonitorReading {
    MonitorReading {
        status: MonitorRowStatus::Ok,
        view: Some(Arc::new(MonitorView {
            sample: HostStatsSample {
                hostname: Some("web-01.internal".into()),
                os: Some("Debian 12".into()),
                ..HostStatsSample::default()
            },
            ..MonitorView::default()
        })),
        ..MonitorReading::default()
    }
}

fn rows_of(
    hosts: &[MonitoredHost],
    readings: &[(&str, MonitorReading)],
    kept_hosts: &[EnvironmentHost],
    kept_states: &[(&str, KeptHostState)],
) -> Vec<MonitorRow> {
    let readings: HashMap<String, MonitorReading> = readings
        .iter()
        .map(|(id, reading)| (id.to_string(), reading.clone()))
        .collect();
    let kept_states: HashMap<String, KeptHostState> = kept_states
        .iter()
        .map(|(key, state)| (key.to_string(), state.clone()))
        .collect();
    build_monitor_rows(hosts, &readings, kept_hosts, &kept_states, resolve)
}

#[test]
fn names_a_connected_host_the_way_the_sidebar_does_and_keeps_this_computer_on_top() {
    let rows = rows_of(
        &[MonitoredHost::local(), web()],
        &[(&web().id, read())],
        &[],
        &[],
    );
    assert_eq!(rows.len(), 2);
    let local = &rows[0];
    assert_eq!(
        (local.id.as_str(), local.label.as_str()),
        ("local", "This computer")
    );
    assert!(local.local && local.pinned && !local.kept);
    assert_eq!(local.reading, MonitorReading::default());
    let remote = &rows[1];
    assert_eq!(remote.id, web().id);
    assert_eq!(remote.label, "Web 01");
    assert_eq!(remote.address.as_deref(), Some("deploy@10.0.0.4"));
    assert_eq!(remote.color.as_deref(), Some("#3b82f6"));
    assert!(!remote.kept && !remote.pinned && !remote.local);
    assert_eq!(remote.source, Some(web_host()));
    assert_eq!(remote.reading, read());
}

#[test]
fn shows_an_ad_hoc_target_under_what_was_dialed_without_repeating_it_as_its_address() {
    let rows = rows_of(&[ad_hoc()], &[], &[], &[]);
    assert_eq!(rows[0].label, "root@192.0.2.9");
    assert!(!rows[0].kept);
    assert_eq!(rows[0].address, None);
    assert_eq!(rows[0].source, None);
}

#[test]
fn gives_a_kept_host_a_row_before_it_has_a_connection() {
    let sign_in = KeptHostState::with_message(KeptHostStatus::SignIn, "Sign-in needed");
    let rows = rows_of(
        &[MonitoredHost::local()],
        &[],
        &[build_host()],
        &[("ssh:build-01", sign_in.clone())],
    );
    let row = &rows[1];
    assert_eq!(row.id, "kept:ssh:build-01");
    assert_eq!(row.label, "build-01");
    assert!(row.kept);
    assert_eq!(row.kept_state, Some(sign_in));
    assert_eq!(row.reading, MonitorReading::default());
    assert_eq!(row.host, None);
}

#[test]
fn marks_the_row_of_the_connection_the_monitor_itself_holds_as_kept_once() {
    let held = MonitoredHost {
        target: Some("build-01".into()),
        conn_ids: vec!["c9".into()],
        ..ad_hoc()
    };
    let rows = rows_of(
        &[MonitoredHost::local(), held],
        &[],
        &[build_host()],
        &[("ssh:build-01", KeptHostState::connected("c9"))],
    );
    assert_eq!(rows.len(), 2);
    let row = &rows[1];
    assert_eq!(row.label, "build-01");
    assert!(row.kept);
    assert_eq!(row.source, Some(build_host()));
    assert_eq!(
        row.kept_state.as_ref().map(|state| state.status),
        Some(KeptHostStatus::Connected)
    );
}

#[test]
fn marks_a_host_kept_that_a_session_already_connected_while_the_monitors_own_dial_is_still_on_its_way()
 {
    let rows = rows_of(
        &[web()],
        &[],
        &[web_host()],
        &[("ssh:web-01", KeptHostState::new(KeptHostStatus::Connecting))],
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, web().id);
    assert!(rows[0].kept);
}

#[test]
fn filters_by_name_address_and_what_the_host_calls_itself() {
    let rows = rows_of(&[web()], &[(&web().id, read())], &[], &[]);
    for filter in ["", "web 01", "10.0.0", "internal", "debian", "web-01"] {
        assert!(monitor_row_matches(&rows[0], filter), "{filter}");
    }
    assert!(!monitor_row_matches(&rows[0], "db"));
}

// --- connections read on request -------------------------------------------------------------

#[test]
fn asks_for_kept_hosts_and_for_rows_the_user_told_to_read_over_every_connection_they_have() {
    let rows = rows_of(
        &[MonitoredHost::local(), web(), ad_hoc()],
        &[],
        &[web_host()],
        &[("ssh:web-01", KeptHostState::connected("c2"))],
    );
    assert_eq!(forced_connections(&rows, &HashSet::new()), ["c1", "c2"]);
    assert_eq!(
        forced_connections(&rows, &HashSet::from([ad_hoc().id])),
        ["c1", "c2", "c7"]
    );
}

#[test]
fn asks_for_nothing_by_default() {
    let rows = rows_of(&[MonitoredHost::local(), web(), ad_hoc()], &[], &[], &[]);
    assert!(forced_connections(&rows, &HashSet::new()).is_empty());
}

// --- the stream ----------------------------------------------------------------------------------

fn sampled(id: &str, sample: HostStatsSample, latency_ms: Option<u64>) -> HostMonitorServerMessage {
    HostMonitorServerMessage::Sample {
        id: id.into(),
        sampled_at: 0,
        sample,
        latency_ms,
    }
}

fn state(id: &str, state: MonitoredHostState, message: Option<&str>) -> HostMonitorServerMessage {
    HostMonitorServerMessage::State {
        id: id.into(),
        state,
        message: message.map(str::to_string),
    }
}

#[test]
fn turns_two_readings_of_a_host_into_rates_and_forgets_hosts_that_left() {
    let mut store = MonitorStore::default();
    let roster = |hosts: Vec<MonitoredHost>| HostMonitorServerMessage::Hosts { hosts };
    store.receive(roster(vec![MonitoredHost::local(), web()]), 5000, 1);
    assert_eq!(store.hosts.len(), 2);
    store.receive(sampled(&web().id, sample(), Some(12)), 5000, 100);
    let first = &store.readings[&web().id];
    assert_eq!(first.status, MonitorRowStatus::Ok);
    assert_eq!((first.latency_ms, first.sampled_at), (Some(12), Some(100)));
    assert_eq!(first.view.as_ref().unwrap().cpu, None);
    store.receive(sampled(&web().id, later(), Some(14)), 5000, 200);
    let second = &store.readings[&web().id];
    assert!(close(second.view.as_ref().unwrap().cpu, 0.25));
    assert!(close(
        second.view.as_ref().unwrap().disk_read_rate,
        10_240.0
    ));
    // The host reconnects under another row: nothing of the old one stays.
    store.receive(roster(vec![MonitoredHost::local()]), 5000, 300);
    assert!(store.readings.is_empty());
    store.receive(roster(vec![MonitoredHost::local(), web()]), 5000, 400);
    store.receive(sampled(&web().id, later(), None), 5000, 500);
    assert_eq!(store.readings[&web().id].view.as_ref().unwrap().cpu, None);
}

#[test]
fn takes_no_rate_from_a_reading_that_is_too_old() {
    let much_later = |seconds: f64| HostStatsSample {
        uptime_seconds: Some(1000.0 + seconds),
        ..later()
    };
    // Thirty seconds at least, and three intervals when those are longer.
    let mut store = MonitorStore::default();
    store.receive(sampled("local", sample(), None), 5000, 0);
    store.receive(sampled("local", much_later(31.0), None), 5000, 0);
    assert_eq!(store.readings["local"].view.as_ref().unwrap().cpu, None);
    let mut slow = MonitorStore::default();
    slow.receive(sampled("local", sample(), None), 60_000, 0);
    slow.receive(sampled("local", much_later(170.0), None), 60_000, 0);
    assert!(slow.readings["local"].view.as_ref().unwrap().cpu.is_some());
}

#[test]
fn keeps_the_last_values_of_a_host_whose_reading_failed_and_drops_them_otherwise() {
    let mut store = MonitorStore::default();
    let id = web().id;
    store.receive(sampled(&id, sample(), Some(12)), 5000, 100);
    store.receive(
        state(&id, MonitoredHostState::Error, Some("Channel open failure")),
        5000,
        200,
    );
    let failed = &store.readings[&id];
    assert_eq!(failed.status, MonitorRowStatus::Error);
    assert_eq!(failed.message.as_deref(), Some("Channel open failure"));
    assert!(failed.view.is_some());
    assert_eq!(
        (failed.latency_ms, failed.sampled_at),
        (Some(12), Some(100))
    );
    store.receive(state(&id, MonitoredHostState::Unsupported, None), 5000, 300);
    let unable = &store.readings[&id];
    assert_eq!(unable.status, MonitorRowStatus::Unsupported);
    assert_eq!((unable.view.as_ref(), unable.latency_ms), (None, None));
    store.retry(&id);
    assert_eq!(store.readings[&id], MonitorReading::default());
}

// --- the note of a row without numbers ---------------------------------------------------------

/// The row of the connected host `web()` with `reading`.
fn connected(reading: MonitorReading) -> MonitorRow {
    rows_of(&[web()], &[(&web().id, reading)], &[], &[]).remove(0)
}

fn in_state(status: MonitorRowStatus, message: Option<&str>) -> MonitorReading {
    MonitorReading {
        status,
        message: message.map(str::to_string),
        ..MonitorReading::default()
    }
}

/// The row of the kept host `build_host()` that has no connection, in `state`.
fn waiting_for_a_connection(state: Option<KeptHostState>) -> MonitorRow {
    let states: Vec<(&str, KeptHostState)> = state
        .into_iter()
        .map(|state| ("ssh:build-01", state))
        .collect();
    rows_of(&[], &[], &[build_host()], &states).remove(0)
}

#[test]
fn says_why_a_connected_host_has_no_numbers_and_what_can_be_done_about_it() {
    let waiting = row_note(&connected(MonitorReading::default())).expect("a note");
    assert_eq!((waiting.text.as_str(), waiting.busy), ("Reading…", true));
    assert_eq!((waiting.tone, waiting.action), (None, None));

    let idle = row_note(&connected(in_state(MonitorRowStatus::Idle, None))).expect("a note");
    assert_eq!(
        idle.text,
        "Not read: no command has run on this connection yet"
    );
    assert_eq!(
        (idle.busy, idle.tone, idle.action),
        (false, None, Some(NoteAction::Read))
    );
    assert!(
        idle.detail
            .is_some_and(|detail| detail.ends_with("Read anyway asks this host once."))
    );

    let unable =
        row_note(&connected(in_state(MonitorRowStatus::Unsupported, None))).expect("a note");
    assert_eq!(
        unable.text,
        "No statistics: the host does not run the commands they are read with"
    );
    assert_eq!(
        (unable.tone, unable.action),
        (None, Some(NoteAction::Retry))
    );

    let failed = row_note(&connected(in_state(
        MonitorRowStatus::Error,
        Some("Channel open failure"),
    )))
    .expect("a note");
    assert_eq!(failed.text, "Channel open failure");
    assert_eq!(
        (failed.tone, failed.action, failed.detail),
        (
            Some(NoteTone::Error),
            None,
            Some("Muxus tries again by itself.")
        )
    );
    let unexplained = row_note(&connected(in_state(MonitorRowStatus::Error, None)));
    assert_eq!(
        unexplained.map(|note| note.text).as_deref(),
        Some("The last reading failed")
    );
}

#[test]
fn keeps_the_numbers_of_a_host_whose_last_reading_failed_and_marks_them_as_older() {
    let read = connected(read());
    assert_eq!(row_note(&read), None);
    assert!(!row_is_stale(&read));

    let failed = connected(MonitorReading {
        status: MonitorRowStatus::Error,
        message: Some("Channel open failure".into()),
        ..self::read()
    });
    assert_eq!(row_note(&failed), None);
    assert!(row_is_stale(&failed));
    // A host that never had a reading has a note, and nothing to mark.
    assert!(!row_is_stale(&connected(in_state(
        MonitorRowStatus::Error,
        None
    ))));
}

#[test]
fn says_what_a_kept_host_without_a_connection_waits_for() {
    for state in [None, Some(KeptHostState::new(KeptHostStatus::Connecting))] {
        let note = row_note(&waiting_for_a_connection(state)).expect("a note");
        assert_eq!((note.text.as_str(), note.busy), ("Connecting…", true));
        assert_eq!(note.action, None);
    }

    let sign_in = row_note(&waiting_for_a_connection(Some(
        KeptHostState::with_message(KeptHostStatus::SignIn, "Sign-in needed"),
    )))
    .expect("a note");
    assert_eq!(sign_in.text, "Sign-in needed");
    assert_eq!(
        (sign_in.tone, sign_in.action, sign_in.busy),
        (Some(NoteTone::Warning), Some(NoteAction::Connect), false)
    );

    let lost = row_note(&waiting_for_a_connection(Some(
        KeptHostState::with_message(KeptHostStatus::Failed, "The connection was lost."),
    )))
    .expect("a note");
    assert_eq!(lost.text, "Not connected: The connection was lost.");
    assert_eq!(
        (lost.tone, lost.action),
        (Some(NoteTone::Error), Some(NoteAction::Connect))
    );
    let unexplained = row_note(&waiting_for_a_connection(Some(KeptHostState::new(
        KeptHostStatus::Failed,
    ))));
    assert_eq!(
        unexplained.map(|note| note.text).as_deref(),
        Some("Not connected: the connection failed")
    );
}

// --- the table's columns -----------------------------------------------------------------------

fn near(value: f32, expected: f32) -> bool {
    (value - expected).abs() < 0.01
}

/// The columns a new profile shows, as wide as the reference picture has them.
const DEFAULT_TRACKS: [Track; 7] = [
    Track::Content(77.5),
    Track::Content(98.8),
    Track::Content(61.5),
    Track::Content(98.8),
    Track::Content(98.8),
    Track::Content(192.8),
    Track::Content(192.8),
];

#[test]
fn gives_the_host_what_the_default_window_has_left_beside_the_numbers() {
    let tracks = table_tracks(1365., &DEFAULT_TRACKS, 80.);
    assert!(near(tracks.host, 464.0), "{}", tracks.host);
    assert_eq!(tracks.width, 1365.);
    assert_eq!(tracks.actions, 80.);
    assert!(near(tracks.middle(), 821.0));
    // Nothing to scroll: the numbers take exactly what the host and the buttons leave.
    assert!(near(
        tracks.width - tracks.host - tracks.actions,
        tracks.middle()
    ));
    let (start, end) = tracks.span(1);
    assert!(near(start, 77.5) && near(end, 176.3));
}

#[test]
fn never_squeezes_the_host_below_its_minimum_and_scrolls_the_numbers_instead() {
    let tracks = table_tracks(800., &DEFAULT_TRACKS, 80.);
    assert_eq!(tracks.host, 180.);
    assert!(near(tracks.width, 1081.0), "{}", tracks.width);
    assert!(tracks.middle() > 800. - tracks.host - tracks.actions);
}

#[test]
fn shares_the_width_that_is_left_between_the_host_and_the_columns_of_text() {
    let columns = [
        Track::Content(100.),
        Track::Share { content: 90. },
        Track::Share { content: 150. },
    ];
    // 820 px are left for 1.6 + 1 + 1 shares.
    let tracks = table_tracks(1000., &columns, 80.);
    let share = 820. / 3.6;
    assert!(near(tracks.host, share * 1.6), "{}", tracks.host);
    assert!(near(tracks.columns[1], share) && near(tracks.columns[2], share));
    assert_eq!((tracks.columns[0], tracks.width), (100., 1000.));

    // Too narrow for that: a share is what the widest text needs, the host has 1.6 of
    // them, and the table is wider than its pane.
    let narrow = table_tracks(600., &columns, 80.);
    assert_eq!(narrow.columns, [100., 150., 150.]);
    assert_eq!((narrow.host, narrow.width), (240., 720.));

    // A column of text is never narrower than 120 px, however short its text.
    let short = table_tracks(300., &[Track::Share { content: 40. }], 80.);
    assert_eq!(short.columns, [120.]);
    assert_eq!((short.host, short.width), (192., 392.));
}

#[test]
fn scrolls_a_column_into_view_no_further_than_it_has_to() {
    // Already in view.
    assert_eq!(scrolled_into_view(0., 300., 100., 200.), 0.);
    assert_eq!(scrolled_into_view(50., 300., 100., 350.), 50.);
    // Off to the right: its end comes to the right edge.
    assert_eq!(scrolled_into_view(0., 300., 250., 400.), 100.);
    // Off to the left: its start comes to the left edge.
    assert_eq!(scrolled_into_view(200., 300., 50., 150.), 50.);
    // Wider than what shows: its start.
    assert_eq!(scrolled_into_view(0., 100., 50., 400.), 50.);
}

// --- kept hosts ------------------------------------------------------------------------------------

#[test]
fn waits_longer_before_each_redial_of_a_kept_host() {
    let seconds = |attempts| kept_host_retry_delay(attempts);
    assert_eq!(seconds(0), Duration::ZERO);
    assert_eq!(seconds(1), Duration::from_secs(15));
    assert_eq!(seconds(2), Duration::from_secs(30));
    assert_eq!(seconds(5), Duration::from_secs(300));
    assert_eq!(seconds(40), Duration::from_secs(300));
}
