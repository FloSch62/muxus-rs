//! The host monitor's table (`client/src/host-monitor.ts`), kept free of the UI so it can be
//! tested: which columns exist, how two readings become rates, what a cell says and how rows
//! are ordered. The stored column list and sort, and their checks, live with the preferences
//! (`muxus_store::prefs::state`).

use std::cmp::Ordering;

use muxus_core::api::HostStatsSample;
use muxus_core::collate::{base_numeric_compare, numeric_compare};
use muxus_core::host_monitor::MonitoredHostState;
use muxus_session::stats::view::{
    HostStatsView, TimedSample, format_bytes, format_percent, format_rate, format_uptime,
    host_stats_view, js_to_fixed, memory_used,
};
use muxus_store::prefs::state::{MonitorColumn, MonitorHostKey, MonitorSort, MonitorSortKey};

/// Columns after the host's name, in table order.
pub const MONITOR_COLUMNS: [MonitorColumn; 13] = [
    MonitorColumn::Latency,
    MonitorColumn::Cpu,
    MonitorColumn::Load,
    MonitorColumn::Memory,
    MonitorColumn::Swap,
    MonitorColumn::Disk,
    MonitorColumn::DiskIo,
    MonitorColumn::Network,
    MonitorColumn::Gpu,
    MonitorColumn::Uptime,
    MonitorColumn::Users,
    MonitorColumn::Os,
    MonitorColumn::Kernel,
];

pub fn monitor_column_label(column: MonitorColumn) -> &'static str {
    match column {
        MonitorColumn::Latency => "Latency",
        MonitorColumn::Cpu => "CPU",
        MonitorColumn::Load => "Load",
        MonitorColumn::Memory => "Memory",
        MonitorColumn::Swap => "Swap",
        MonitorColumn::Disk => "Disk",
        MonitorColumn::DiskIo => "Disk I/O",
        MonitorColumn::Network => "Network",
        MonitorColumn::Gpu => "GPU",
        MonitorColumn::Uptime => "Uptime",
        MonitorColumn::Users => "Users",
        MonitorColumn::Os => "System",
        MonitorColumn::Kernel => "Kernel",
    }
}

/// What each column shows, for the column menu.
pub fn monitor_column_hint(column: MonitorColumn) -> &'static str {
    match column {
        MonitorColumn::Latency => "How long the host takes to start answering",
        MonitorColumn::Cpu => "Busy share of all cores",
        MonitorColumn::Load => "Load average over 1, 5 and 15 minutes",
        MonitorColumn::Memory => "Memory in use",
        MonitorColumn::Swap => "Swap in use",
        MonitorColumn::Disk => "Space used on the root filesystem",
        MonitorColumn::DiskIo => "Bytes read and written per second, all disks",
        MonitorColumn::Network => "Traffic on the default route\u{2019}s interface",
        MonitorColumn::Gpu => "NVIDIA GPU load and memory, read with nvidia-smi",
        MonitorColumn::Uptime => "Time since boot",
        MonitorColumn::Users => "Logged-in users",
        MonitorColumn::Os => "Operating system",
        MonitorColumn::Kernel => "Kernel release",
    }
}

/// Numbers line up on the right; text reads from the left (`MONITOR_TEXT_COLUMNS`).
pub fn is_monitor_text_column(column: MonitorColumn) -> bool {
    matches!(
        column,
        MonitorColumn::Os | MonitorColumn::Kernel | MonitorColumn::Users
    )
}

/// Turn a column on or off, keeping the table's order.
pub fn with_monitor_column(
    columns: &[MonitorColumn],
    column: MonitorColumn,
    shown: bool,
) -> Vec<MonitorColumn> {
    MONITOR_COLUMNS
        .into_iter()
        .filter(|entry| {
            if *entry == column {
                shown
            } else {
                columns.contains(entry)
            }
        })
        .collect()
}

pub const HOST_SORT_KEY: MonitorSortKey = MonitorSortKey::Host(MonitorHostKey::Host);

/// A header click: the same column turns around, another one starts with what one looks for
/// there, the busiest host first and names from A.
pub fn next_monitor_sort(current: MonitorSort, key: MonitorSortKey) -> MonitorSort {
    if current.key == key {
        return MonitorSort {
            key,
            descending: !current.descending,
        };
    }
    let text = matches!(
        key,
        MonitorSortKey::Host(_) | MonitorSortKey::Column(MonitorColumn::Os | MonitorColumn::Kernel)
    );
    MonitorSort {
        key,
        descending: !text,
    }
}

/// `2 s`, `1 min`.
pub fn monitor_interval_label(interval_ms: u64) -> String {
    let seconds = interval_ms as f64 / 1000.0;
    if seconds >= 60.0 {
        format!("{} min", seconds / 60.0)
    } else {
        format!("{seconds} s")
    }
}

/// The latest reading with the rates since the one before.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorView {
    pub sample: HostStatsSample,
    /// Busy share of all cores since the previous reading, 0 to 1.
    pub cpu: Option<f64>,
    /// Bytes per second since the previous reading.
    pub receive_rate: Option<f64>,
    pub send_rate: Option<f64>,
    /// Bytes per second since the previous reading, over all disks.
    pub disk_read_rate: Option<f64>,
    pub disk_write_rate: Option<f64>,
}

impl MonitorView {
    /// A view of one reading, without rates.
    pub fn of(sample: HostStatsSample) -> Self {
        Self {
            sample,
            cpu: None,
            receive_rate: None,
            send_rate: None,
            disk_read_rate: None,
            disk_write_rate: None,
        }
    }
}

/// [`host_stats_view`] plus the disk rates the monitor shows.
pub fn monitor_view(current: &TimedSample, previous: Option<&TimedSample>) -> MonitorView {
    let HostStatsView {
        sample,
        cpu,
        receive_rate,
        send_rate,
    } = host_stats_view(current, previous);
    let mut view = MonitorView {
        cpu,
        receive_rate,
        send_rate,
        ..MonitorView::of(sample)
    };
    let seconds = previous.map_or(0.0, |previous| current.at - previous.at);
    if let (Some(now), Some(before)) = (
        current.sample.disk_io,
        previous.and_then(|previous| previous.sample.disk_io),
    ) && seconds > 0.0
    {
        let read = now.read_bytes as f64 - before.read_bytes as f64;
        let written = now.written_bytes as f64 - before.written_bytes as f64;
        // Counters that went backwards mean a reboot or a disk that left.
        if read >= 0.0 {
            view.disk_read_rate = Some(read / seconds);
        }
        if written >= 0.0 {
            view.disk_write_rate = Some(written / seconds);
        }
    }
    view
}

/// Where a row stands: waiting for its first reading, read, or why it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorRowStatus {
    Waiting,
    Ok,
    Unread(MonitoredHostState),
}

/// What is known about one host of the monitor.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorReading {
    pub status: MonitorRowStatus,
    /// Why the host has no reading, in the backend's words.
    pub message: Option<String>,
    pub view: Option<MonitorView>,
    pub latency_ms: Option<u64>,
    /// When the shown values were read, by this computer's clock, in milliseconds.
    pub sampled_at: Option<i64>,
}

impl MonitorReading {
    /// `WAITING_READING`.
    pub const WAITING: Self = Self::with_status(MonitorRowStatus::Waiting);

    pub const fn with_status(status: MonitorRowStatus) -> Self {
        Self {
            status,
            message: None,
            view: None,
            latency_ms: None,
            sampled_at: None,
        }
    }
}

impl Default for MonitorReading {
    fn default() -> Self {
        Self::WAITING
    }
}

fn fraction(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (used / total).clamp(0.0, 1.0))
}

pub fn memory_fraction(sample: &HostStatsSample) -> Option<f64> {
    let memory = sample.memory.as_ref()?;
    fraction(memory_used(memory) as f64, memory.total_bytes as f64)
}

pub fn swap_fraction(sample: &HostStatsSample) -> Option<f64> {
    let memory = sample.memory.as_ref()?;
    let total = memory.swap_total_bytes.filter(|total| *total > 0)?;
    let free = memory.swap_free_bytes?;
    fraction(total as f64 - free as f64, total as f64)
}

pub fn disk_fraction(sample: &HostStatsSample) -> Option<f64> {
    let disk = sample.disk.as_ref()?;
    fraction(disk.used_bytes as f64, disk.total_bytes as f64)
}

/// The busiest card stands for a host with several.
pub fn gpu_utilization(sample: &HostStatsSample) -> Option<f64> {
    sample
        .gpus
        .iter()
        .flatten()
        .filter_map(|gpu| gpu.utilization)
        .reduce(f64::max)
}

fn sum(first: Option<f64>, second: Option<f64>) -> Option<f64> {
    (first.is_some() || second.is_some()).then(|| first.unwrap_or(0.0) + second.unwrap_or(0.0))
}

/// What a column orders a row by.
#[derive(Debug, Clone, PartialEq)]
pub enum MonitorSortValue {
    Number(f64),
    Text(String),
}

/// What a column orders a row by; `None` sorts last either way.
pub fn monitor_sort_value(
    key: MonitorSortKey,
    label: &str,
    reading: &MonitorReading,
) -> Option<MonitorSortValue> {
    use MonitorSortValue::{Number, Text};
    let column = match key {
        MonitorSortKey::Host(_) => return Some(Text(label.to_lowercase())),
        MonitorSortKey::Column(MonitorColumn::Latency) => {
            return reading.latency_ms.map(|latency| Number(latency as f64));
        }
        MonitorSortKey::Column(column) => column,
    };
    let view = reading.view.as_ref()?;
    let sample = &view.sample;
    match column {
        MonitorColumn::Latency => None,
        MonitorColumn::Cpu => view.cpu.map(Number),
        MonitorColumn::Load => sample.load_average.map(|load| Number(load[0])),
        MonitorColumn::Memory => memory_fraction(sample).map(Number),
        MonitorColumn::Swap => swap_fraction(sample).map(Number),
        MonitorColumn::Disk => disk_fraction(sample).map(Number),
        MonitorColumn::DiskIo => sum(view.disk_read_rate, view.disk_write_rate).map(Number),
        MonitorColumn::Network => sum(view.receive_rate, view.send_rate).map(Number),
        MonitorColumn::Gpu => gpu_utilization(sample).map(Number),
        MonitorColumn::Uptime => sample.uptime_seconds.map(Number),
        MonitorColumn::Users => sample
            .users
            .as_ref()
            .map(|users| Number(users.len() as f64)),
        MonitorColumn::Os => sample.os.as_ref().map(|os| Text(os.to_lowercase())),
        MonitorColumn::Kernel => sample
            .kernel
            .as_ref()
            .map(|kernel| Text(kernel.to_lowercase())),
    }
}

/// A row [`sort_monitor_rows`] can order.
pub trait SortableMonitorRow {
    fn label(&self) -> &str;
    fn reading(&self) -> &MonitorReading;
    /// This computer's row stays first whatever the order.
    fn pinned(&self) -> bool;
}

fn compare_values(left: &MonitorSortValue, right: &MonitorSortValue) -> Ordering {
    match (left, right) {
        (MonitorSortValue::Number(left), MonitorSortValue::Number(right)) => {
            left.partial_cmp(right).unwrap_or(Ordering::Equal)
        }
        _ => numeric_compare(&sort_text(left), &sort_text(right)),
    }
}

fn sort_text(value: &MonitorSortValue) -> String {
    match value {
        MonitorSortValue::Number(number) => number.to_string(),
        MonitorSortValue::Text(text) => text.clone(),
    }
}

/// Order rows by a column. Hosts without a value there go last, and equal ones by name.
pub fn sort_monitor_rows<T: SortableMonitorRow + Clone>(rows: &[T], sort: MonitorSort) -> Vec<T> {
    let by_name = |a: &T, b: &T| base_numeric_compare(a.label(), b.label());
    let mut sorted = rows.to_vec();
    sorted.sort_by(|a, b| {
        if a.pinned() != b.pinned() {
            return if a.pinned() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let left = monitor_sort_value(sort.key, a.label(), a.reading());
        let right = monitor_sort_value(sort.key, b.label(), b.reading());
        let (left, right) = match (left, right) {
            (Some(left), Some(right)) => (left, right),
            (None, None) => return by_name(a, b),
            (None, Some(_)) => return Ordering::Greater,
            (Some(_), None) => return Ordering::Less,
        };
        match compare_values(&left, &right) {
            Ordering::Equal => by_name(a, b),
            order if sort.descending => order.reverse(),
            order => order,
        }
    });
    sorted
}

/// 8 ms, 240 ms, 1.4 s.
pub fn format_latency(milliseconds: f64) -> String {
    if milliseconds < 1000.0 {
        format!("{} ms", (milliseconds + 0.5).floor())
    } else {
        format!("{} s", js_to_fixed(milliseconds / 1000.0, 1))
    }
}

/// Latency at which a host reads as slow, and as very slow.
pub const LATENCY_WARNING_MS: u64 = 400;
pub const LATENCY_CRITICAL_MS: u64 = 1500;

/// A value shown as a bar with its number beside it.
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorMeter {
    pub fraction: f64,
    pub text: String,
}

/// What a cell shows: a meter, plain text, or nothing known. `detail` is the longer story,
/// for its tooltip.
#[derive(Debug, Clone, PartialEq)]
pub enum MonitorCell {
    Meter {
        meter: MonitorMeter,
        detail: Option<String>,
    },
    Text {
        text: String,
        detail: Option<String>,
    },
    Empty,
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

fn meter_cell(value: Option<f64>, detail: Option<String>) -> MonitorCell {
    match value {
        Some(fraction) => MonitorCell::Meter {
            meter: MonitorMeter {
                fraction,
                text: format_percent(fraction),
            },
            detail: non_empty(detail),
        },
        None => MonitorCell::Empty,
    }
}

fn text_cell(text: Option<String>, detail: Option<String>) -> MonitorCell {
    match non_empty(text) {
        Some(text) => MonitorCell::Text {
            text,
            detail: non_empty(detail),
        },
        None => MonitorCell::Empty,
    }
}

fn rate_pair(down: Option<f64>, up: Option<f64>, down_mark: &str, up_mark: &str) -> Option<String> {
    if down.is_none() && up.is_none() {
        return None;
    }
    let rate = |value: Option<f64>| value.map_or_else(|| "\u{2013}".to_owned(), format_rate);
    Some(format!(
        "{down_mark} {}  {up_mark} {}",
        rate(down),
        rate(up)
    ))
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// A cell's content, with the longer story for its tooltip.
pub fn monitor_cell(column: MonitorColumn, reading: &MonitorReading) -> MonitorCell {
    if column == MonitorColumn::Latency {
        return text_cell(
            reading
                .latency_ms
                .map(|latency| format_latency(latency as f64)),
            None,
        );
    }
    let Some(view) = reading.view.as_ref() else {
        return MonitorCell::Empty;
    };
    let sample = &view.sample;
    match column {
        MonitorColumn::Latency => MonitorCell::Empty,
        MonitorColumn::Cpu => meter_cell(
            view.cpu,
            sample.cores.map(|cores| plural(cores as usize, "core")),
        ),
        MonitorColumn::Load => match sample.load_average {
            Some(load) => text_cell(
                Some(js_to_fixed(load[0], 2)),
                Some(format!(
                    "{} over 1, 5 and 15 minutes",
                    load.map(|value| js_to_fixed(value, 2)).join("  ")
                )),
            ),
            None => MonitorCell::Empty,
        },
        MonitorColumn::Memory => match &sample.memory {
            Some(memory) => meter_cell(
                memory_fraction(sample),
                Some(format!(
                    "{} of {}",
                    format_bytes(memory_used(memory) as f64),
                    format_bytes(memory.total_bytes as f64)
                )),
            ),
            None => MonitorCell::Empty,
        },
        MonitorColumn::Swap => {
            let memory = sample.memory.as_ref();
            let total = memory.and_then(|memory| memory.swap_total_bytes);
            let free = memory.and_then(|memory| memory.swap_free_bytes);
            match (total, free) {
                (Some(0), _) => text_cell(Some("none".into()), None),
                (Some(total), Some(free)) => meter_cell(
                    swap_fraction(sample),
                    Some(format!(
                        "{} of {}",
                        format_bytes(total as f64 - free as f64),
                        format_bytes(total as f64)
                    )),
                ),
                _ => MonitorCell::Empty,
            }
        }
        MonitorColumn::Disk => match &sample.disk {
            Some(disk) => meter_cell(
                disk_fraction(sample),
                Some(format!(
                    "{} of {} on {}, {} free",
                    format_bytes(disk.used_bytes as f64),
                    format_bytes(disk.total_bytes as f64),
                    disk.mount,
                    format_bytes(disk.available_bytes as f64)
                )),
            ),
            None => MonitorCell::Empty,
        },
        MonitorColumn::DiskIo => text_cell(
            rate_pair(view.disk_read_rate, view.disk_write_rate, "R", "W"),
            Some("Read and written per second, all disks".into()),
        ),
        MonitorColumn::Network => text_cell(
            rate_pair(view.receive_rate, view.send_rate, "\u{2193}", "\u{2191}"),
            sample
                .network
                .as_ref()
                .map(|network| format!("Received and sent per second on {}", network.interface)),
        ),
        MonitorColumn::Gpu => {
            let gpus = sample.gpus.as_deref().unwrap_or_default();
            if gpus.is_empty() {
                return MonitorCell::Empty;
            }
            let detail = gpus
                .iter()
                .map(|gpu| {
                    let memory = match (gpu.memory_used_bytes, gpu.memory_total_bytes) {
                        (Some(used), Some(total)) => Some(format!(
                            "{} of {}",
                            format_bytes(used as f64),
                            format_bytes(total as f64)
                        )),
                        _ => None,
                    };
                    [
                        Some(
                            gpu.name
                                .clone()
                                .unwrap_or_else(|| format!("GPU {}", gpu.index)),
                        ),
                        gpu.utilization.map(format_percent),
                        memory,
                        gpu.temperature_celsius
                            .map(|celsius| format!("{celsius} \u{b0}C")),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" \u{b7} ")
                })
                .collect::<Vec<_>>()
                .join("\n");
            match gpu_utilization(sample) {
                Some(busiest) => meter_cell(Some(busiest), Some(detail)),
                None => text_cell(Some(plural(gpus.len(), "GPU")), Some(detail)),
            }
        }
        MonitorColumn::Uptime => text_cell(sample.uptime_seconds.map(format_uptime), None),
        MonitorColumn::Users => match &sample.users {
            Some(users) => {
                let mut names: Vec<&str> = Vec::new();
                for user in users {
                    if !names.contains(&user.as_str()) {
                        names.push(user);
                    }
                }
                text_cell(Some(users.len().to_string()), Some(names.join(", ")))
            }
            None => MonitorCell::Empty,
        },
        MonitorColumn::Os => text_cell(sample.os.clone(), None),
        MonitorColumn::Kernel => text_cell(sample.kernel.clone(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::api::{
        CpuTime, DiskIoStats, DiskStats, HostGpuSample, MemoryStats, NetworkStats,
    };
    use muxus_session::stats::view::timed_sample;
    use muxus_store::prefs::state::DEFAULT_MONITOR_COLUMNS;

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
            disk_io: Some(DiskIoStats {
                read_bytes: 10_102_400,
                written_bytes: 22_048_000,
            }),
            ..sample()
        }
    }

    fn reading(
        sample: HostStatsSample,
        previous: Option<HostStatsSample>,
        latency_ms: Option<u64>,
    ) -> MonitorReading {
        MonitorReading {
            view: Some(monitor_view(
                &timed_sample(sample, 0),
                previous.map(|previous| timed_sample(previous, 0)).as_ref(),
            )),
            latency_ms,
            ..MonitorReading::with_status(MonitorRowStatus::Ok)
        }
    }

    fn close(value: Option<f64>, expected: f64) -> bool {
        value.is_some_and(|value| (value - expected).abs() < 0.005)
    }

    fn meter(fraction: f64, text: &str, detail: Option<&str>) -> MonitorCell {
        MonitorCell::Meter {
            meter: MonitorMeter {
                fraction,
                text: text.into(),
            },
            detail: detail.map(Into::into),
        }
    }

    fn text(text: &str, detail: Option<&str>) -> MonitorCell {
        MonitorCell::Text {
            text: text.into(),
            detail: detail.map(Into::into),
        }
    }

    fn cell_text(cell: &MonitorCell) -> Option<&str> {
        match cell {
            MonitorCell::Meter { meter, .. } => Some(&meter.text),
            MonitorCell::Text { text, .. } => Some(text),
            MonitorCell::Empty => None,
        }
    }

    // `isMonitorColumnList`, `isMonitorSort` and `isMonitorInterval` are the preference checks,
    // tested with the preferences in `muxus-store/tests/prefs_migration.rs`.

    #[test]
    fn leaves_the_column_that_costs_every_host_a_moment_off_until_it_is_asked_for() {
        assert!(!DEFAULT_MONITOR_COLUMNS.contains(&MonitorColumn::Gpu));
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
        assert_eq!(monitor_interval_label(2000), "2 s");
        assert_eq!(monitor_interval_label(60_000), "1 min");
    }

    #[test]
    fn adds_disk_rates_to_the_status_bars_cpu_and_network_rates() {
        let view = monitor_view(&timed_sample(later(), 0), Some(&timed_sample(sample(), 0)));
        assert!(close(view.cpu, 0.25));
        assert!(close(view.receive_rate, 2048.0));
        assert!(close(view.disk_read_rate, 10_240.0));
        assert!(close(view.disk_write_rate, 204_800.0));
    }

    #[test]
    fn has_no_rates_from_one_reading_or_from_counters_that_went_backwards() {
        assert_eq!(
            monitor_view(&timed_sample(sample(), 0), None).disk_read_rate,
            None
        );
        let rebooted = HostStatsSample {
            disk_io: Some(DiskIoStats {
                read_bytes: 5,
                written_bytes: 30_000_000,
            }),
            ..later()
        };
        let view = monitor_view(&timed_sample(rebooted, 0), Some(&timed_sample(sample(), 0)));
        assert_eq!(view.disk_read_rate, None);
        assert!(view.disk_write_rate.is_some_and(|rate| rate > 0.0));
    }

    #[test]
    fn draws_usage_as_a_meter_with_the_amounts_behind_it() {
        let now = reading(later(), Some(sample()), Some(42));
        assert_eq!(
            monitor_cell(MonitorColumn::Cpu, &now),
            meter(0.25, "25%", Some("4 cores"))
        );
        assert_eq!(
            monitor_cell(MonitorColumn::Memory, &now),
            meter(0.25, "25%", Some("2 GB of 8 GB"))
        );
        assert_eq!(
            cell_text(&monitor_cell(MonitorColumn::Swap, &now)),
            Some("50%")
        );
        assert_eq!(
            monitor_cell(MonitorColumn::Disk, &now),
            meter(0.9, "90%", Some("90 GB of 100 GB on /, 10 GB free"))
        );
    }

    #[test]
    fn writes_rates_load_uptime_and_latency_as_text() {
        let now = reading(later(), Some(sample()), Some(42));
        assert_eq!(
            monitor_cell(MonitorColumn::Latency, &now),
            text("42 ms", None)
        );
        assert_eq!(
            cell_text(&monitor_cell(MonitorColumn::Load, &now)),
            Some("0.50")
        );
        assert_eq!(
            cell_text(&monitor_cell(MonitorColumn::DiskIo, &now)),
            Some("R 10 KB/s  W 200 KB/s")
        );
        assert_eq!(
            cell_text(&monitor_cell(MonitorColumn::Network, &now)),
            Some("\u{2193} 2 KB/s  \u{2191} 512 B/s")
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
            monitor_cell(MonitorColumn::Cpu, &MonitorReading::WAITING),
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
                        memory_used_bytes: None,
                        memory_total_bytes: None,
                        temperature_celsius: None,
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
                Some(
                    "RTX 4090 \u{b7} 20% \u{b7} 2 GB of 24 GB \u{b7} 50 \u{b0}C\nRTX 4090 \u{b7} 90%"
                )
            )
        );
    }

    #[test]
    fn formats_latency_in_the_unit_that_reads_best() {
        assert_eq!(format_latency(8.4), "8 ms");
        assert_eq!(format_latency(999.0), "999 ms");
        assert_eq!(format_latency(1400.0), "1.4 s");
    }

    #[derive(Clone)]
    struct Row {
        label: &'static str,
        reading: MonitorReading,
        pinned: bool,
    }

    impl SortableMonitorRow for Row {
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

    fn rows() -> Vec<Row> {
        let busy = HostStatsSample {
            cpu_time: Some(CpuTime {
                total: 2000.0,
                idle: 1000.0,
            }),
            ..later()
        };
        vec![
            Row {
                label: "web-10",
                reading: reading(busy, Some(sample()), Some(30)),
                pinned: false,
            },
            Row {
                label: "web-2",
                reading: reading(later(), Some(sample()), Some(300)),
                pinned: false,
            },
            Row {
                label: "router",
                reading: MonitorReading::with_status(MonitorRowStatus::Unread(
                    MonitoredHostState::Idle,
                )),
                pinned: false,
            },
            Row {
                label: "This computer",
                reading: reading(later(), Some(sample()), None),
                pinned: true,
            },
        ]
    }

    fn names(key: MonitorSortKey, descending: bool) -> Vec<&'static str> {
        sort_monitor_rows(&rows(), MonitorSort { key, descending })
            .into_iter()
            .map(|row| row.label)
            .collect()
    }

    const LATENCY: MonitorSortKey = MonitorSortKey::Column(MonitorColumn::Latency);
    const CPU: MonitorSortKey = MonitorSortKey::Column(MonitorColumn::Cpu);

    #[test]
    fn orders_names_the_way_a_person_would_with_this_computer_first() {
        assert_eq!(
            names(HOST_SORT_KEY, false),
            ["This computer", "router", "web-2", "web-10"]
        );
        assert_eq!(
            names(HOST_SORT_KEY, true),
            ["This computer", "web-10", "web-2", "router"]
        );
    }

    #[test]
    fn puts_hosts_without_a_value_last_in_either_direction() {
        assert_eq!(
            names(LATENCY, true),
            ["This computer", "web-2", "web-10", "router"]
        );
        assert_eq!(
            names(LATENCY, false),
            ["This computer", "web-10", "web-2", "router"]
        );
    }

    #[test]
    fn orders_by_the_number_behind_a_cell_not_by_its_text() {
        let Some(MonitorSortValue::Number(cpu)) =
            monitor_sort_value(CPU, "web-10", &rows()[0].reading)
        else {
            panic!("no CPU value");
        };
        assert!((cpu - 0.8).abs() < 0.005);
        assert_eq!(names(CPU, true)[1..], ["web-10", "web-2", "router"]);
    }

    #[test]
    fn orders_text_columns_by_their_numbers_and_tells_accents_apart() {
        let os = |label: &'static str, os: &str| Row {
            label,
            reading: reading(
                HostStatsSample {
                    os: Some(os.into()),
                    ..sample()
                },
                None,
                None,
            ),
            pinned: false,
        };
        let rows = vec![
            os("a", "d\u{e9}bian 12"),
            os("b", "debian 12"),
            os("c", "debian 9"),
        ];
        let sort = MonitorSort {
            key: MonitorSortKey::Column(MonitorColumn::Os),
            descending: false,
        };
        let names: Vec<_> = sort_monitor_rows(&rows, sort)
            .into_iter()
            .map(|row| row.label)
            .collect();
        assert_eq!(names, ["c", "b", "a"]);
    }

    #[test]
    fn starts_a_number_column_with_the_busiest_host_and_a_name_column_from_a() {
        let sort = |key, descending| MonitorSort { key, descending };
        let os = MonitorSortKey::Column(MonitorColumn::Os);
        assert_eq!(
            next_monitor_sort(sort(HOST_SORT_KEY, false), CPU),
            sort(CPU, true)
        );
        assert_eq!(next_monitor_sort(sort(CPU, true), CPU), sort(CPU, false));
        assert_eq!(
            next_monitor_sort(sort(CPU, true), HOST_SORT_KEY),
            sort(HOST_SORT_KEY, false)
        );
        assert_eq!(next_monitor_sort(sort(CPU, true), os), sort(os, false));
    }
}
