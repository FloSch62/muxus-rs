//! `components/HostStatsPane.tsx` and `api/host-stats.ts`: the statistics of one host, as a
//! pane beside its terminals. The pane asks the backend while it is shown (every 3 s, every
//! 15 s while the window is not the focused one, the second reading after 1 s so that rates
//! appear at once), and what it read outlives its attention, so a pane shown again has its
//! last values at once.

use std::collections::HashMap;
use std::time::Duration;

use muxus_core::api::{HostStatsResponse, HostStatsSample};
use muxus_core::local_files::LOCAL_FILES_CONNECTION;
use muxus_session::stats::view::{
    HostStatsView, TimedSample, describe_users, format_bytes, format_percent, format_rate,
    format_uptime, host_stats_view, js_to_fixed, memory_used, timed_sample,
};
use muxus_session::{ApiError, Backend};
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, Render,
    StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::meter::{clamped, meter_fill};
use muxus_ui::widgets::pane_notice::pane_notice;
use muxus_ui::widgets::transition::Eased;
use muxus_ui::widgets::typography;
use muxus_ui::widgets::usage_meter;

use super::view::usage_level;

/// How often a host is read while the window has the focus.
pub const POLL: Duration = Duration::from_secs(3);
/// Without the focus the readings stay in view but are rarely taken.
pub const UNFOCUSED_POLL: Duration = Duration::from_secs(15);
/// The second reading comes sooner, so CPU and traffic appear right away.
pub const FIRST_RATE: Duration = Duration::from_secs(1);
/// How long a host that could not be read is left alone.
pub const RETRY: Duration = Duration::from_secs(15);
/// Rates over a longer gap (a hidden window, a tab shown again) are not current.
pub const MAX_RATE_GAP_SECONDS: f64 = 30.;

/// Where a pane's statistics come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostStatsSource {
    Local,
    Ssh(String),
}

impl HostStatsSource {
    /// The source of a pane on the connection `conn_id`.
    pub fn of_connection(conn_id: &str) -> Self {
        if conn_id == LOCAL_FILES_CONNECTION {
            Self::Local
        } else {
            Self::Ssh(conn_id.to_string())
        }
    }

    /// A connection id names one transport, so readings kept under it can never describe
    /// a different host.
    pub fn key(&self) -> String {
        match self {
            Self::Local => "local".into(),
            Self::Ssh(conn_id) => format!("ssh:{conn_id}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum HostStatsState {
    #[default]
    Loading,
    /// `stale`: the last reading failed and these values are older.
    Ok {
        view: Box<HostStatsView>,
        stale: bool,
    },
    Unsupported,
    Error(String),
}

/// What is known of one source: what the pane shows, and the reading its rates start from.
#[derive(Debug, Clone, Default)]
pub struct HostStatsReadings {
    pub state: HostStatsState,
    latest: Option<TimedSample>,
}

impl HostStatsReadings {
    /// Take one answer in. `focused`: the window has the focus. Says how long to wait
    /// before the host is read again, or `None` where it is not asked again.
    pub fn store(
        &mut self,
        response: Result<HostStatsResponse, ApiError>,
        focused: bool,
    ) -> Option<Duration> {
        match response {
            // A host that cannot run the probe is not asked again on this connection.
            Ok(HostStatsResponse::Unsupported { .. }) => {
                *self = Self {
                    state: HostStatsState::Unsupported,
                    latest: None,
                };
                None
            }
            Ok(HostStatsResponse::Ok { sampled_at, sample }) => {
                let current = timed_sample(sample, sampled_at);
                let previous = self
                    .latest
                    .take()
                    .filter(|latest| current.at - latest.at <= MAX_RATE_GAP_SECONDS);
                self.state = HostStatsState::Ok {
                    view: Box::new(host_stats_view(&current, previous.as_ref())),
                    stale: false,
                };
                self.latest = Some(current);
                Some(if previous.is_none() {
                    FIRST_RATE
                } else if focused {
                    POLL
                } else {
                    UNFOCUSED_POLL
                })
            }
            Err(error) => {
                match &mut self.state {
                    HostStatsState::Ok { stale, .. } => *stale = true,
                    state => *state = HostStatsState::Error(error.to_string()),
                }
                Some(RETRY)
            }
        }
    }
}

/// The value of a reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatsValue {
    Text(String),
    /// ↓ received ↑ sent.
    Traffic {
        received: String,
        sent: String,
    },
}

/// One reading: its name, its value, a meter where it is a share of something, and the
/// figures behind it (`Reading`).
#[derive(Debug, Clone, PartialEq)]
pub struct StatsReading {
    pub label: String,
    pub value: StatsValue,
    pub meter: Option<f64>,
    pub detail: Option<String>,
}

impl StatsReading {
    fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: StatsValue::Text(value.into()),
            meter: None,
            detail: None,
        }
    }

    fn meter(mut self, fraction: f64) -> Self {
        self.meter = Some(fraction);
        self
    }

    fn detail(mut self, detail: Option<String>) -> Self {
        self.detail = detail;
        self
    }
}

/// Parts that exist, on one line (`details`).
fn details<const N: usize>(parts: [Option<String>; N]) -> Option<String> {
    let line = parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    (!line.is_empty()).then_some(line)
}

/// The name of the host over the readings, and what it runs (`HostStatsPane`).
pub fn stats_heading(sample: &HostStatsSample) -> Option<(String, Option<String>)> {
    let named = |text: &Option<String>| text.as_deref().is_some_and(|text| !text.is_empty());
    if !named(&sample.hostname) && !named(&sample.os) {
        return None;
    }
    let title = sample.hostname.clone().or_else(|| sample.os.clone())?;
    let os = named(&sample.hostname).then(|| sample.os.clone()).flatten();
    Some((title, details([os, sample.kernel.clone()])))
}

/// The readings of a host, in the order the pane lists them (`Readings`).
pub fn stats_readings(view: &HostStatsView) -> Vec<StatsReading> {
    let sample = &view.sample;
    let load = sample
        .load_average
        .map(|load| format!("Load {}", load.map(|value| js_to_fixed(value, 2)).join(" ")));
    let cores = sample
        .cores
        .filter(|cores| *cores > 0)
        .map(|cores| format!("{cores} {}", if cores == 1 { "core" } else { "cores" }));
    let mut readings = Vec::new();
    if sample.cpu_time.is_some() {
        readings.push(
            StatsReading::text("CPU", view.cpu.map_or("…".into(), format_percent))
                .meter(view.cpu.unwrap_or(0.))
                .detail(details([cores, load])),
        );
    } else if let Some(average) = sample.load_average {
        // No CPU counters (macOS and BSD hosts): the load average stands in.
        readings.push(
            StatsReading::text("Load", js_to_fixed(average[0], 2)).detail(details([cores, load])),
        );
    }
    if let Some(memory) = sample
        .memory
        .as_ref()
        .filter(|memory| memory.total_bytes > 0)
    {
        let used = memory_used(memory) as f64;
        let total = memory.total_bytes as f64;
        let swap = match (memory.swap_total_bytes, memory.swap_free_bytes) {
            (Some(total), Some(free)) if total > 0 => Some(format!(
                "Swap {} of {}",
                format_bytes(total as f64 - free as f64),
                format_bytes(total as f64)
            )),
            _ => None,
        };
        readings.push(
            StatsReading::text(
                "Memory",
                format!("{} of {}", format_bytes(used), format_bytes(total)),
            )
            .meter(used / total)
            .detail(details([
                Some(format!(
                    "{} available",
                    format_bytes(memory.available_bytes as f64)
                )),
                swap,
            ])),
        );
    }
    if let Some(disk) = sample.disk.as_ref().filter(|disk| disk.total_bytes > 0) {
        // Like df: the share of the space users can have, so root's reserve counts as full.
        let usable = disk.used_bytes as f64 + disk.available_bytes as f64;
        readings.push(
            StatsReading::text(
                format!("Disk {}", disk.mount),
                format!(
                    "{} of {}",
                    format_bytes(disk.used_bytes as f64),
                    format_bytes(disk.total_bytes as f64)
                ),
            )
            .meter(if usable > 0. {
                disk.used_bytes as f64 / usable
            } else {
                0.
            })
            .detail(Some(format!(
                "{} free",
                format_bytes(disk.available_bytes as f64)
            ))),
        );
    }
    if let Some(network) = &sample.network {
        let rate = |rate: Option<f64>| rate.map_or("…".into(), format_rate);
        readings.push(StatsReading {
            label: "Network".into(),
            value: StatsValue::Traffic {
                received: rate(view.receive_rate),
                sent: rate(view.send_rate),
            },
            meter: None,
            detail: details([Some(network.interface.clone())]),
        });
    }
    if let Some(uptime) = sample.uptime_seconds {
        readings.push(StatsReading::text("Uptime", format_uptime(uptime)));
    }
    if let Some(users) = &sample.users {
        readings.push(
            StatsReading::text("Logged in", users.len().to_string())
                .detail((!users.is_empty()).then(|| describe_users(users))),
        );
    }
    readings
}

/// The statistics of one host (`HostStatsPane`).
pub struct HostStatsPane {
    backend: Backend,
    /// What is read now: nothing while the pane is not shown.
    source: Option<HostStatsSource>,
    focused: bool,
    /// The last readings of every source this pane has shown.
    readings: HashMap<String, HostStatsReadings>,
    /// How full each meter is drawn, by the name of its reading: a meter stays where it
    /// is while readings are shown, and moves to each new value over 300 ms.
    fills: HashMap<&'static str, Eased>,
    task: Option<Task<()>>,
}

impl HostStatsPane {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            source: None,
            focused: true,
            readings: HashMap::new(),
            fills: HashMap::new(),
            task: None,
        }
    }

    /// `connId` and `visible` of the pane, and whether its window has the focus. A pane
    /// that is not shown reads nothing.
    pub fn sync(&mut self, conn_id: &str, visible: bool, focused: bool, cx: &mut Context<Self>) {
        self.focused = focused;
        let source = visible.then(|| HostStatsSource::of_connection(conn_id));
        if source == self.source {
            return;
        }
        self.source = source.clone();
        self.task = None;
        cx.notify();
        let Some(source) = source else {
            return;
        };
        let key = source.key();
        // A host that cannot run the probe is not asked again on this connection.
        if self.readings.entry(key.clone()).or_default().state == HostStatsState::Unsupported {
            return;
        }
        let backend = self.backend.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            loop {
                let response = match &source {
                    HostStatsSource::Local => backend.local_host_stats().await,
                    HostStatsSource::Ssh(conn_id) => backend.ssh_host_stats(conn_id).await,
                };
                let Ok(Some(delay)) = this.update(cx, |this, cx| {
                    let focused = this.focused;
                    let delay = this
                        .readings
                        .entry(key.clone())
                        .or_default()
                        .store(response, focused);
                    cx.notify();
                    delay
                }) else {
                    return;
                };
                cx.background_executor().timer(delay).await;
            }
        }));
    }

    /// Show `readings` of `source` without asking a backend (scenes and tests).
    pub fn show(
        &mut self,
        source: HostStatsSource,
        readings: HostStatsReadings,
        cx: &mut Context<Self>,
    ) {
        self.task = None;
        self.readings.insert(source.key(), readings);
        self.source = Some(source);
        cx.notify();
    }

    /// What the pane shows: nothing while it is not shown itself.
    pub fn state(&self) -> Option<&HostStatsState> {
        let key = self.source.as_ref()?.key();
        self.readings.get(&key).map(|readings| &readings.state)
    }

    /// How full the meter of a reading ("CPU", "Memory", "Disk") is drawn at this
    /// moment: 0 to 1.
    pub fn meter_fill(&self, reading: &str, cx: &App) -> Option<f32> {
        let now = cx.background_executor().now();
        Some(self.fills.get(reading)?.value_at(now))
    }

    /// How full each of these readings' meters is drawn in this frame. A meter that was
    /// not drawn before starts where it belongs; one that was moves there
    /// (`transition: transform 300ms ease-out`).
    fn eased(
        &mut self,
        readings: &[StatsReading],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Option<f32>> {
        let now = cx.background_executor().now();
        let at_once = cx.reduce_motion();
        let mut moving = false;
        let mut drawn = Vec::new();
        let fills = readings
            .iter()
            .map(|reading| {
                let to = clamped(reading.meter? as f32);
                let slot = meter_slot(&reading.label);
                let fill = self.fills.entry(slot).or_insert_with(|| meter_fill(to));
                if at_once {
                    fill.set(to);
                } else {
                    fill.aim(to, now);
                }
                moving |= !fill.settled_at(now);
                drawn.push(slot);
                Some(fill.value_at(now))
            })
            .collect();
        self.fills.retain(|slot, _| drawn.contains(slot));
        if moving {
            window.request_animation_frame();
        }
        fills
    }
}

/// Which of the pane's meters a reading has: the list keeps each in its place, whatever
/// the host calls its root filesystem.
fn meter_slot(label: &str) -> &'static str {
    if label.starts_with("Disk") {
        "Disk"
    } else if label == "Memory" {
        "Memory"
    } else {
        "CPU"
    }
}

/// One reading; `fill` is how full its meter is drawn.
fn reading(reading: StatsReading, fill: Option<f32>, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let body = theme.typography.body2;
    let value = match reading.value {
        StatsValue::Text(text) => label(text)
            .variant(body)
            .tabular_nums()
            .color(p.sidebar_ink)
            .no_truncate()
            .into_any_element(),
        StatsValue::Traffic { received, sent } => {
            let arrow = |arrow: &'static str| {
                label(arrow)
                    .variant(body)
                    .color(p.text.secondary)
                    .no_truncate()
            };
            let rate = |rate: String| {
                label(format!(" {rate}"))
                    .variant(body)
                    .tabular_nums()
                    .color(p.sidebar_ink)
                    .no_truncate()
            };
            div()
                .flex()
                .flex_none()
                .child(arrow("↓"))
                .child(rate(received))
                .child(div().flex_none().ml(px(10.)).child(arrow("↑")))
                .child(rate(sent))
                .into_any_element()
        }
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(12.))
                .child(
                    div().flex_1().min_w_0().child(
                        label(reading.label)
                            .variant(body)
                            .tracking(-0.1)
                            .color(p.text.secondary),
                    ),
                )
                .child(div().flex_none().child(value)),
        )
        .children(reading.meter.map(|fraction| {
            // The colour is the reading's own at once; the length follows it.
            let drawn = fill.unwrap_or(fraction as f32);
            usage_meter(theme, drawn, usage_level(fraction)).w_full()
        }))
        .children(reading.detail.map(|detail| {
            paragraph(detail)
                .variant(typography::caption())
                .color(p.text.secondary)
        }))
        .into_any_element()
}

impl Render for HostStatsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let view = match self.state() {
            Some(HostStatsState::Ok { view, .. }) => view,
            state => {
                let message = match state {
                    Some(HostStatsState::Unsupported) => "This host gives no statistics".into(),
                    Some(HostStatsState::Error(message)) => message.clone(),
                    _ => "Reading statistics…".to_string(),
                };
                // The meters are gone with the readings; they come back at their values.
                self.fills.clear();
                return pane_notice(&theme, message, None).into_any_element();
            }
        };
        let (heading, readings) = (stats_heading(&view.sample), stats_readings(view));
        let fills = self.eased(&readings, window, cx);
        let heading = heading.map(|(title, runs)| {
            div()
                .mb(px(16.))
                .child(
                    label(title)
                        .variant(typography::subtitle2())
                        .color(p.text.primary),
                )
                .children(runs.map(|runs| {
                    paragraph(runs)
                        .variant(typography::caption())
                        .color(p.text.secondary)
                }))
        });
        div()
            .id("host-stats")
            .size_full()
            .overflow_y_scroll()
            .child(
                div().p(px(16.)).max_w(px(420.)).children(heading).child(
                    div().flex().flex_col().gap(px(14.)).children(
                        readings
                            .into_iter()
                            .zip(fills)
                            .map(|(item, fill)| reading(item, fill, &theme)),
                    ),
                ),
            )
            .into_any_element()
    }
}
