//! The host monitor's table, kept free of the view so it can be tested
//! (`client/src/host-monitor.ts`): how two readings become rates, what a cell says and
//! how rows are ordered.

use std::cmp::Ordering;
use std::sync::Arc;

use muxus_core::api::HostStatsSample;
use muxus_core::collate::base_numeric_compare;
use muxus_core::host_monitor::{HOST_MONITOR_INTERVALS_MS, MonitoredHost, MonitoredHostState};
use muxus_session::stats::view::{
    TimedSample, format_bytes, format_percent, format_rate, format_uptime, host_stats_view,
    js_to_fixed, memory_used,
};

use super::columns::{MonitorColumn, MonitorSort, MonitorSortKey};

/// What a column is called and what it says of itself. The column is the store's type
/// (the preferences name it), so its words are given to it here.
pub trait MonitorColumnText {
    /// `MONITOR_COLUMN_LABELS`.
    fn label(self) -> &'static str;
    /// What the column shows, for the column menu (`MONITOR_COLUMN_HINTS`).
    fn hint(self) -> &'static str;
    /// Numbers line up on the right; text reads from the left (`MONITOR_TEXT_COLUMNS`).
    fn is_text(&self) -> bool;
}

impl MonitorColumnText for MonitorColumn {
    fn label(self) -> &'static str {
        match self {
            Self::Latency => "Latency",
            Self::Cpu => "CPU",
            Self::Load => "Load",
            Self::Memory => "Memory",
            Self::Swap => "Swap",
            Self::Disk => "Disk",
            Self::DiskIo => "Disk I/O",
            Self::Network => "Network",
            Self::Gpu => "GPU",
            Self::Uptime => "Uptime",
            Self::Users => "Users",
            Self::Os => "System",
            Self::Kernel => "Kernel",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Latency => "How long the host takes to start answering",
            Self::Cpu => "Busy share of all cores",
            Self::Load => "Load average over 1, 5 and 15 minutes",
            Self::Memory => "Memory in use",
            Self::Swap => "Swap in use",
            Self::Disk => "Space used on the root filesystem",
            Self::DiskIo => "Bytes read and written per second, all disks",
            Self::Network => "Traffic on the default route’s interface",
            Self::Gpu => "NVIDIA GPU load and memory, read with nvidia-smi",
            Self::Uptime => "Time since boot",
            Self::Users => "Logged-in users",
            Self::Os => "Operating system",
            Self::Kernel => "Kernel release",
        }
    }

    fn is_text(&self) -> bool {
        matches!(self, Self::Os | Self::Kernel | Self::Users)
    }
}

/// `isMonitorInterval`: one of the offered intervals.
pub fn is_monitor_interval(interval_ms: u32) -> bool {
    HOST_MONITOR_INTERVALS_MS.contains(&interval_ms)
}

/// `2 s`, `1 min`.
pub fn monitor_interval_label(interval_ms: u32) -> String {
    let seconds = interval_ms / 1000;
    if seconds >= 60 {
        format!("{} min", seconds / 60)
    } else {
        format!("{seconds} s")
    }
}

/// The latest reading with the rates since the one before.
#[derive(Debug, Clone, PartialEq, Default)]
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

/// The status bar's view plus the disk rates the monitor shows (`monitorView`).
pub fn monitor_view(current: &TimedSample, previous: Option<&TimedSample>) -> MonitorView {
    let stats = host_stats_view(current, previous);
    let mut view = MonitorView {
        sample: stats.sample,
        cpu: stats.cpu,
        receive_rate: stats.receive_rate,
        send_rate: stats.send_rate,
        disk_read_rate: None,
        disk_write_rate: None,
    };
    let seconds = previous.map_or(0.0, |previous| current.at - previous.at);
    let before = previous.and_then(|previous| previous.sample.disk_io);
    if let (Some(now), Some(before)) = (current.sample.disk_io, before)
        && seconds > 0.0
    {
        // Counters that went backwards mean a reboot or a disk that left.
        if now.read_bytes >= before.read_bytes {
            view.disk_read_rate = Some((now.read_bytes - before.read_bytes) as f64 / seconds);
        }
        if now.written_bytes >= before.written_bytes {
            view.disk_write_rate =
                Some((now.written_bytes - before.written_bytes) as f64 / seconds);
        }
    }
    view
}

/// Where a row stands: waiting for its first reading, read, or why it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MonitorRowStatus {
    #[default]
    Waiting,
    Ok,
    Idle,
    Unsupported,
    Error,
}

impl From<MonitoredHostState> for MonitorRowStatus {
    fn from(state: MonitoredHostState) -> Self {
        match state {
            MonitoredHostState::Idle => Self::Idle,
            MonitoredHostState::Unsupported => Self::Unsupported,
            MonitoredHostState::Error => Self::Error,
        }
    }
}

/// What is known about one host of the monitor. The default is `WAITING_READING`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MonitorReading {
    pub status: MonitorRowStatus,
    /// Why the host has no reading, in the backend's words.
    pub message: Option<String>,
    pub view: Option<Arc<MonitorView>>,
    pub latency_ms: Option<u64>,
    /// When the shown values were read, by this computer's clock.
    pub sampled_at: Option<i64>,
}

fn fraction(used: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (used / total).clamp(0.0, 1.0))
}

pub fn memory_fraction(sample: &HostStatsSample) -> Option<f64> {
    let memory = sample.memory.as_ref()?;
    fraction(memory_used(memory) as f64, memory.total_bytes as f64)
}

/// Swap in use and in all, for a host that has some.
fn swap(sample: &HostStatsSample) -> Option<(u64, u64)> {
    let memory = sample.memory.as_ref()?;
    let total = memory.swap_total_bytes.filter(|total| *total > 0)?;
    Some((total.saturating_sub(memory.swap_free_bytes?), total))
}

pub fn swap_fraction(sample: &HostStatsSample) -> Option<f64> {
    let (used, total) = swap(sample)?;
    fraction(used as f64, total as f64)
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
    match (first, second) {
        (None, None) => None,
        (first, second) => Some(first.unwrap_or(0.0) + second.unwrap_or(0.0)),
    }
}

/// What a column orders a row by.
#[derive(Debug, Clone, PartialEq)]
pub enum MonitorSortValue {
    Number(f64),
    Text(String),
}

/// What a column orders a row by; `None` sorts last either way (`monitorSortValue`).
pub fn monitor_sort_value(
    key: MonitorSortKey,
    label: &str,
    reading: &MonitorReading,
) -> Option<MonitorSortValue> {
    use MonitorSortValue::{Number, Text};
    let column = match key {
        MonitorSortKey::Host => return Some(Text(label.to_lowercase())),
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

/// A row as [`sort_monitor_rows`] sees it.
pub trait SortableMonitorRow {
    fn label(&self) -> &str;
    fn reading(&self) -> &MonitorReading;
    /// This computer's row stays first whatever the order.
    fn pinned(&self) -> bool;
}

/// Order rows by a column. Hosts without a value there go last, and equal ones by name
/// (`sortMonitorRows`).
pub fn sort_monitor_rows<T: SortableMonitorRow>(rows: &mut [T], sort: MonitorSort) {
    let by_name = |a: &T, b: &T| base_numeric_compare(a.label(), b.label());
    rows.sort_by(|a, b| {
        if a.pinned() != b.pinned() {
            return if a.pinned() {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        let left = monitor_sort_value(sort.key, a.label(), a.reading());
        let right = monitor_sort_value(sort.key, b.label(), b.reading());
        let order = match (&left, &right) {
            (None, None) => return by_name(a, b),
            (None, Some(_)) => return Ordering::Greater,
            (Some(_), None) => return Ordering::Less,
            (Some(MonitorSortValue::Number(left)), Some(MonitorSortValue::Number(right))) => {
                left.partial_cmp(right).unwrap_or(Ordering::Equal)
            }
            (Some(MonitorSortValue::Text(left)), Some(MonitorSortValue::Text(right))) => {
                base_numeric_compare(left, right)
            }
            // A column holds one kind of value; this only keeps the order total.
            (Some(MonitorSortValue::Number(_)), Some(MonitorSortValue::Text(_))) => Ordering::Less,
            (Some(MonitorSortValue::Text(_)), Some(MonitorSortValue::Number(_))) => {
                Ordering::Greater
            }
        };
        match order {
            Ordering::Equal => by_name(a, b),
            order if sort.descending => order.reverse(),
            order => order,
        }
    });
}

/// 8 ms, 240 ms, 1.4 s.
pub fn format_latency(milliseconds: f64) -> String {
    if milliseconds < 1000.0 {
        format!("{} ms", milliseconds.round())
    } else {
        format!("{} s", js_to_fixed(milliseconds / 1000.0, 1))
    }
}

/// Latency at which a host reads as slow, and as very slow.
pub const LATENCY_WARNING_MS: u64 = 400;
pub const LATENCY_CRITICAL_MS: u64 = 1500;

/// What a cell shows: a meter with its number beside it, plain text, or nothing known.
/// `detail` is the longer story, for the cell's tooltip.
#[derive(Debug, Clone, PartialEq)]
pub enum MonitorCell {
    Meter {
        fraction: f64,
        text: String,
        detail: Option<String>,
    },
    Text {
        text: String,
        detail: Option<String>,
    },
    Empty,
}

impl MonitorCell {
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Meter { detail, .. } | Self::Text { detail, .. } => detail.as_deref(),
            Self::Empty => None,
        }
    }
}

fn meter_cell(value: Option<f64>, detail: Option<String>) -> MonitorCell {
    match value {
        Some(fraction) => MonitorCell::Meter {
            fraction,
            text: format_percent(fraction),
            detail: detail.filter(|detail| !detail.is_empty()),
        },
        None => MonitorCell::Empty,
    }
}

fn text_cell(text: Option<String>, detail: Option<String>) -> MonitorCell {
    match text.filter(|text| !text.is_empty()) {
        Some(text) => MonitorCell::Text {
            text,
            detail: detail.filter(|detail| !detail.is_empty()),
        },
        None => MonitorCell::Empty,
    }
}

fn rate_pair(down: Option<f64>, up: Option<f64>, down_mark: &str, up_mark: &str) -> Option<String> {
    if down.is_none() && up.is_none() {
        return None;
    }
    let rate = |value: Option<f64>| value.map_or_else(|| "–".to_string(), format_rate);
    Some(format!(
        "{down_mark} {}  {up_mark} {}",
        rate(down),
        rate(up)
    ))
}

/// A number as JavaScript writes it into a string: no `.0` on a whole one.
fn plain_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// A cell's content, with the longer story for its tooltip (`monitorCell`).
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
            sample
                .cores
                .filter(|cores| *cores > 0)
                .map(|cores| format!("{cores} core{}", plural(cores as usize))),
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
            let total = sample.memory.as_ref().and_then(|m| m.swap_total_bytes);
            if total == Some(0) {
                return text_cell(Some("none".into()), None);
            }
            match swap(sample) {
                Some((used, total)) => meter_cell(
                    swap_fraction(sample),
                    Some(format!(
                        "{} of {}",
                        format_bytes(used as f64),
                        format_bytes(total as f64)
                    )),
                ),
                None => MonitorCell::Empty,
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
            rate_pair(view.receive_rate, view.send_rate, "↓", "↑"),
            sample
                .network
                .as_ref()
                .map(|network| format!("Received and sent per second on {}", network.interface)),
        ),
        MonitorColumn::Gpu => {
            let Some(gpus) = sample.gpus.as_ref().filter(|gpus| !gpus.is_empty()) else {
                return MonitorCell::Empty;
            };
            let detail = gpus
                .iter()
                .map(|gpu| {
                    [
                        Some(
                            gpu.name
                                .clone()
                                .unwrap_or_else(|| format!("GPU {}", gpu.index)),
                        ),
                        gpu.utilization.map(format_percent),
                        gpu.memory_used_bytes
                            .zip(gpu.memory_total_bytes)
                            .map(|(used, total)| {
                                format!(
                                    "{} of {}",
                                    format_bytes(used as f64),
                                    format_bytes(total as f64)
                                )
                            }),
                        gpu.temperature_celsius
                            .map(|celsius| format!("{} °C", plain_number(celsius))),
                    ]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ")
                })
                .collect::<Vec<_>>()
                .join("\n");
            match gpu_utilization(sample) {
                Some(busiest) => meter_cell(Some(busiest), Some(detail)),
                None => text_cell(
                    Some(format!("{} GPU{}", gpus.len(), plural(gpus.len()))),
                    Some(detail),
                ),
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

/// A row's host as shown when no saved host or tab names it.
pub fn monitored_host_fallback_label(host: &MonitoredHost) -> String {
    if host.is_local() {
        return "This computer".into();
    }
    host.target
        .clone()
        .or_else(|| host.host.clone())
        .unwrap_or_else(|| host.id.clone())
}

/// `deploy@10.0.0.4:2222`, with the port only when it is not 22.
pub fn monitored_host_address(host: &MonitoredHost) -> Option<String> {
    if host.is_local() {
        return None;
    }
    let name = host.host.as_deref().filter(|name| !name.is_empty())?;
    let mut address = String::new();
    if let Some(user) = host.user.as_deref().filter(|user| !user.is_empty()) {
        address.push_str(user);
        address.push('@');
    }
    if name.contains(':') {
        address.push_str(&format!("[{name}]"));
    } else {
        address.push_str(name);
    }
    if let Some(port) = host.port.filter(|port| *port != 0 && *port != 22) {
        address.push_str(&format!(":{port}"));
    }
    Some(address)
}
