//! `client/src/components/StatusBar.tsx` and `api/host-stats.ts`: the active
//! session's host at a glance along the bottom of the window. Only the tab in
//! front is polled (every 3 s while the window has the focus and every 15 s
//! while it has not, the second reading after 1 s so rates appear at once);
//! readings outlive the bar's attention, so switching back to a tab shows its
//! last values at once.
//!
//! The bar is part of the window's canvas, like the top bar: no line parts it
//! from the sheets above. A reading that has no room is not cut in half: the
//! system's name gives way first, then the host's down to 80px, then the
//! readings leave from the end of the row, whole.

use std::collections::HashMap;
use std::time::Duration;

use muxus_app::keymap::hints::console_escape_labels;
use muxus_app::model::SessionProfile;
use muxus_app::state::tabs::{TabStatus, TabsState, TerminalTab};
use muxus_core::api::HostStatsResponse;
use muxus_session::ApiError;
use muxus_session::stats::view::{
    HostStatsView, MeterLevel, TimedSample, describe_users, format_bytes, format_percent,
    format_rate, format_uptime, host_stats_view, js_to_fixed, memory_used, meter_level,
    timed_sample,
};
use muxus_store::prefs::layout::{StatusBarItem, with_status_bar_item};
use muxus_term::special_keys::CONSOLE_ESCAPE;
use muxus_ui::gpui_kit::{
    AnyElement, ClickEvent, Context, Div, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, Task, Window,
    div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::{ActiveTheme, Theme, layout};
use muxus_ui::widgets::focus::{KeepFocus, TabStop};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::meter::METER_WIDTH;
use muxus_ui::widgets::tooltip::{AnchorBounds, Tooltip, bounds_probe};
use muxus_ui::widgets::{IconButton, Placement, UsageLevel, usage_meter};

use crate::ui::prefs::STATUS_BAR_ITEMS;
use crate::ui::shell::{AppShell, ShellMenu};

/// How often the bar refreshes while the window has the focus.
const POLL: Duration = Duration::from_secs(3);
/// Without the focus the bar stays visible but is rarely read.
const UNFOCUSED_POLL: Duration = Duration::from_secs(15);
/// The second reading comes sooner, so CPU and traffic appear right away.
const FIRST_RATE: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_secs(15);
/// Rates over a longer gap (a tab shown again) are not current.
const MAX_RATE_GAP_SECONDS: f64 = 30.;
/// Between the parts of one reading (`gap: 0.75` of `Stat`).
const STAT_GAP: f32 = 6.;

/// Where a tab's statistics come from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum StatsSource {
    Local,
    Ssh(String),
}

impl StatsSource {
    fn key(&self) -> String {
        match self {
            StatsSource::Local => "local".into(),
            StatsSource::Ssh(conn_id) => format!("ssh:{conn_id}"),
        }
    }

    /// The SSH session's connection; `None` for this computer.
    fn conn_id(&self) -> Option<&str> {
        match self {
            StatsSource::Local => None,
            StatsSource::Ssh(conn_id) => Some(conn_id),
        }
    }
}

/// What the bar knows about one source.
#[derive(Clone, Debug)]
enum HostStatsState {
    Loading,
    /// `stale`: the last reading failed and these values are older.
    Ok {
        view: Box<HostStatsView>,
        stale: bool,
    },
    Unsupported,
    Error(String),
}

struct StatsEntry {
    state: HostStatsState,
    latest: Option<TimedSample>,
}

/// The polling of the active tab's host, and the last reading of every host.
#[derive(Default)]
pub struct HostStatsPoller {
    pub key: Option<String>,
    cache: HashMap<String, StatsEntry>,
    task: Option<Task<()>>,
    /// Where each reading was painted last, by item: its tooltip's anchor.
    anchors: HashMap<&'static str, AnchorBounds>,
}

impl HostStatsPoller {
    fn current(&self) -> Option<&HostStatsState> {
        self.key
            .as_ref()
            .and_then(|key| self.cache.get(key))
            .map(|entry| &entry.state)
    }

    /// Tests: take `sample` as the reading of the source in front, read at
    /// `sampled_at`, and stop asking the host.
    #[cfg(test)]
    pub fn pin_reading(&mut self, sampled_at: i64, sample: muxus_core::api::HostStatsSample) {
        self.task = None;
        if let Some(key) = self.key.clone() {
            let reading = HostStatsResponse::Ok { sampled_at, sample };
            self.store(&key, Ok(reading), true);
        }
    }

    /// Take one reading in; the delay before the next, or `None` to stop.
    /// `focused`: the window has the focus (`document.hasFocus()`).
    fn store(
        &mut self,
        key: &str,
        response: Result<HostStatsResponse, ApiError>,
        focused: bool,
    ) -> Option<Duration> {
        let entry = self
            .cache
            .entry(key.to_string())
            .or_insert_with(|| StatsEntry {
                state: HostStatsState::Loading,
                latest: None,
            });
        match response {
            // A host that cannot run the probe is not asked again on this connection.
            Ok(HostStatsResponse::Unsupported { .. }) => {
                *entry = StatsEntry {
                    state: HostStatsState::Unsupported,
                    latest: None,
                };
                None
            }
            Ok(HostStatsResponse::Ok { sampled_at, sample }) => {
                let current = timed_sample(sample, sampled_at);
                let previous = entry
                    .latest
                    .take()
                    .filter(|latest| current.at - latest.at <= MAX_RATE_GAP_SECONDS);
                entry.state = HostStatsState::Ok {
                    view: Box::new(host_stats_view(&current, previous.as_ref())),
                    stale: false,
                };
                entry.latest = Some(current);
                Some(if previous.is_none() {
                    FIRST_RATE
                } else if focused {
                    POLL
                } else {
                    UNFOCUSED_POLL
                })
            }
            Err(error) => {
                match &mut entry.state {
                    HostStatsState::Ok { stale, .. } => *stale = true,
                    state => *state = HostStatsState::Error(error.to_string()),
                }
                Some(RETRY)
            }
        }
    }
}

/// The active tab's statistics source, or why it has none (`tabSource`).
fn tab_source(tab: Option<&TerminalTab>) -> Result<StatsSource, &'static str> {
    let Some(tab) = tab else {
        return Err("No session in this tab");
    };
    let Some(profile) = &tab.profile else {
        return Err("No session in this tab");
    };
    if !matches!(
        profile,
        SessionProfile::Ssh { .. } | SessionProfile::Local { .. }
    ) {
        return Err("Statistics are shown for SSH and local sessions");
    }
    if tab.status != TabStatus::Connected {
        return Err("Not connected");
    }
    if matches!(profile, SessionProfile::Local { .. }) {
        return Ok(StatsSource::Local);
    }
    if tab.system_open_ssh == Some(true) && tab.sftp_available == Some(false) {
        return Err("Statistics are not available for this system OpenSSH session");
    }
    tab.conn_id
        .clone()
        .map(StatsSource::Ssh)
        .ok_or("Not connected")
}

/// The tab the bar speaks of: the one in front, and for a pane that still asks
/// what to show the session it was added beside (`activeTab` of
/// `StatusBarContent`).
fn status_tab(tabs: &TabsState) -> Option<&TerminalTab> {
    let tab = tabs.active_tab()?;
    tab.new_pane
        .as_ref()
        .and_then(|new_pane| tabs.tab(&new_pane.source))
        .or(Some(tab))
}

/// Tooltip lines that exist, on one line (`details`).
fn details<'a>(parts: impl IntoIterator<Item = Option<&'a str>>) -> String {
    parts
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn plural_cores(cores: u32) -> String {
    format!("{cores} {}", if cores == 1 { "core" } else { "cores" })
}

/// `new Date(...).toLocaleString()` in the en-US form the client shows.
fn up_since(uptime_seconds: f64) -> String {
    let since =
        chrono::Local::now() - chrono::Duration::milliseconds((uptime_seconds * 1000.) as i64);
    since.format("%-m/%-d/%Y, %-I:%M:%S %p").to_string()
}

/// The text and decorations of one item, or `None` when the host does not report it.
struct StatParts {
    label: Option<&'static str>,
    tooltip: String,
    meter: Option<f64>,
    flex: StatFlex,
    value: StatValue,
}

/// How a reading takes its place in the row (`flex` of `Stat`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatFlex {
    /// As wide as its text, never narrower (`flex: none`).
    Fixed,
    /// The host's name (`flex: 1000 0 80px`): 80px, or its own width when
    /// that is less, and first to grow into the room the readings leave.
    Hostname,
    /// The system's name (`flex: 1 1 0px`): what is left over, up to its own
    /// width, and nothing at all below 24px.
    Os,
}

enum StatValue {
    Ink(String),
    Muted(String),
    /// ↓ received ↑ sent.
    Traffic(String, String),
}

fn stat_parts(item: StatusBarItem, view: &HostStatsView) -> Option<StatParts> {
    let sample = &view.sample;
    let parts = match item {
        StatusBarItem::Hostname => {
            let hostname = sample.hostname.as_deref().filter(|name| !name.is_empty())?;
            StatParts {
                label: None,
                tooltip: details([Some(hostname), sample.kernel.as_deref()]),
                meter: None,
                flex: StatFlex::Hostname,
                value: StatValue::Ink(hostname.to_string()),
            }
        }
        StatusBarItem::Os => {
            let os = sample.os.as_deref().filter(|os| !os.is_empty())?;
            StatParts {
                label: None,
                tooltip: sample.kernel.clone().unwrap_or_else(|| os.to_string()),
                meter: None,
                flex: StatFlex::Os,
                value: StatValue::Muted(os.to_string()),
            }
        }
        StatusBarItem::Cpu => {
            let load = sample.load_average.map(|load| {
                format!(
                    "Load average {}",
                    load.iter()
                        .map(|value| js_to_fixed(*value, 2))
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            });
            let cores = sample.cores.filter(|cores| *cores > 0).map(plural_cores);
            if view.cpu.is_none() && sample.cpu_time.is_none() {
                // No CPU counters (macOS and BSD hosts): the load average stands in.
                let first = sample.load_average?[0];
                return Some(StatParts {
                    label: Some("Load"),
                    tooltip: details([load.as_deref(), cores.as_deref()]),
                    meter: None,
                    flex: StatFlex::Fixed,
                    value: StatValue::Ink(js_to_fixed(first, 2)),
                });
            }
            sample.cpu_time?;
            let usage = match view.cpu {
                None => "Measuring CPU usage…".to_string(),
                Some(cpu) => format!("CPU usage {}", format_percent(cpu)),
            };
            StatParts {
                label: Some("CPU"),
                tooltip: details([Some(usage.as_str()), cores.as_deref(), load.as_deref()]),
                meter: Some(view.cpu.unwrap_or(0.)),
                flex: StatFlex::Fixed,
                value: StatValue::Ink(view.cpu.map_or("…".into(), format_percent)),
            }
        }
        StatusBarItem::Memory => {
            let memory = sample.memory.filter(|memory| memory.total_bytes > 0)?;
            let used = memory_used(&memory);
            let swap = match (memory.swap_total_bytes, memory.swap_free_bytes) {
                (Some(total), Some(free)) if total > 0 => Some(format!(
                    "Swap {} of {}",
                    format_bytes(total.saturating_sub(free) as f64),
                    format_bytes(total as f64)
                )),
                _ => None,
            };
            let summary = format!(
                "Memory {} used of {}, {} available",
                format_bytes(used as f64),
                format_bytes(memory.total_bytes as f64),
                format_bytes(memory.available_bytes as f64)
            );
            StatParts {
                label: Some("RAM"),
                tooltip: details([Some(summary.as_str()), swap.as_deref()]),
                meter: Some(used as f64 / memory.total_bytes as f64),
                flex: StatFlex::Fixed,
                value: StatValue::Ink(format!(
                    "{} / {}",
                    format_bytes(used as f64),
                    format_bytes(memory.total_bytes as f64)
                )),
            }
        }
        StatusBarItem::Disk => {
            let disk = sample.disk.as_ref().filter(|disk| disk.total_bytes > 0)?;
            // Like df: the share of the space users can have, so root's reserve counts as full.
            let usable = disk.used_bytes + disk.available_bytes;
            let fraction = if usable > 0 {
                disk.used_bytes as f64 / usable as f64
            } else {
                0.
            };
            let summary = format!(
                "{} used of {}, {} free",
                format_bytes(disk.used_bytes as f64),
                format_bytes(disk.total_bytes as f64),
                format_bytes(disk.available_bytes as f64)
            );
            StatParts {
                label: Some("Disk"),
                tooltip: details([Some(disk.mount.as_str()), Some(summary.as_str())]),
                meter: Some(fraction),
                flex: StatFlex::Fixed,
                value: StatValue::Ink(format_percent(fraction)),
            }
        }
        StatusBarItem::Network => {
            let network = sample.network.as_ref()?;
            let summary = format!(
                "{} received, {} sent since it came up",
                format_bytes(network.received_bytes as f64),
                format_bytes(network.sent_bytes as f64)
            );
            StatParts {
                label: None,
                tooltip: details([Some(network.interface.as_str()), Some(summary.as_str())]),
                meter: None,
                flex: StatFlex::Fixed,
                value: StatValue::Traffic(
                    view.receive_rate.map_or("…".into(), format_rate),
                    view.send_rate.map_or("…".into(), format_rate),
                ),
            }
        }
        StatusBarItem::Uptime => {
            let uptime = sample.uptime_seconds?;
            StatParts {
                label: Some("Up"),
                tooltip: format!("Up since {}", up_since(uptime)),
                meter: None,
                flex: StatFlex::Fixed,
                value: StatValue::Ink(format_uptime(uptime)),
            }
        }
        StatusBarItem::Users => {
            let users = sample.users.as_ref()?;
            StatParts {
                label: Some("Users"),
                tooltip: if users.is_empty() {
                    "Nobody is logged in".into()
                } else {
                    describe_users(users)
                },
                meter: None,
                flex: StatFlex::Fixed,
                value: StatValue::Ink(users.len().to_string()),
            }
        }
    };
    Some(parts)
}

fn status_text(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(12.)
        .weight(450.)
        .line_height(18.)
        .tracking(-0.1)
        .tabular_nums()
        .color(color)
}

/// `<UsageMeter fraction=… />`: neutral until usage gets high (`meterLevel`).
fn meter(fraction: f64, theme: &Theme) -> Div {
    let clamped = if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    };
    let level = match meter_level(clamped) {
        MeterLevel::Critical => UsageLevel::Critical,
        MeterLevel::Warning => UsageLevel::Warning,
        MeterLevel::Normal => UsageLevel::Normal,
    };
    usage_meter(theme, clamped as f32, level)
}

/// `Stat`: a label in the secondary ink, a meter, and the value.
fn stat_element(
    item: StatusBarItem,
    parts: StatParts,
    anchor: AnchorBounds,
    theme: &Theme,
    window: &Window,
) -> AnyElement {
    let p = theme.palette;
    let mut stat = div()
        .id(SharedString::from(format!("status-{}", item.id())))
        .relative()
        .flex()
        .items_center()
        .gap(px(STAT_GAP))
        // Every reading is as high as the bar, so one that wraps is out of sight.
        .h(px(layout::STATUS_BAR_HEIGHT))
        .tooltip(Tooltip::anchored(
            parts.tooltip,
            anchor.clone(),
            Placement::Top,
        ));
    // What a reading of fixed width adds up to, fractions of a pixel included. The
    // layout rounds every line up to whole device pixels, which over eight readings
    // moves the last one four pixels to the right of where the client has it; a box
    // of the exact sum keeps each reading in its place, and its lines are never cut.
    let mut exact = 0.;
    let mut pieces = 0;
    let mut line = |text: Label| {
        exact += text.exact_width(window);
        text.no_truncate()
    };
    if let Some(text) = parts.label {
        stat = stat.child(line(status_text(text, p.text.secondary)));
        pieces += 1;
    }
    if let Some(fraction) = parts.meter {
        stat = stat.child(meter(fraction, theme));
        pieces += 1;
    }
    let gaps = STAT_GAP * pieces as f32
        + if parts.meter.is_some() {
            METER_WIDTH
        } else {
            0.
        };
    stat = match (parts.value, parts.flex) {
        (StatValue::Ink(text) | StatValue::Muted(text), StatFlex::Hostname) => {
            let value = status_text(text, p.sidebar_ink);
            // `max-width: max-content`: it grows no wider than its name.
            let width = value.natural_width(window);
            stat.flex_grow(1000.)
                .flex_shrink(0.)
                .flex_basis(px(80.))
                .min_w_0()
                .max_w(px(width))
                .child(value)
        }
        (StatValue::Ink(text) | StatValue::Muted(text), StatFlex::Os) => {
            // Below 24px nothing, rather than a lone letter.
            let value = status_text(text, p.text.secondary).hide_below(24.);
            let width = value.natural_width(window);
            stat.flex_grow(1.)
                .flex_shrink(1.)
                .flex_basis(px(0.))
                .min_w_0()
                .max_w(px(width))
                .child(value)
        }
        (StatValue::Ink(text), _) => {
            let value = line(status_text(text, p.sidebar_ink));
            stat.flex_none().w(px(exact + gaps)).child(value)
        }
        (StatValue::Muted(text), _) => {
            let value = line(status_text(text, p.text.secondary));
            stat.flex_none().w(px(exact + gaps)).child(value)
        }
        (StatValue::Traffic(down, up), _) => {
            let value = div()
                .flex()
                .items_center()
                .min_w_0()
                .child(line(status_text("↓", p.text.secondary)))
                .child(line(status_text(format!(" {down} "), p.sidebar_ink)))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .ml(px(STAT_GAP))
                        .child(line(status_text("↑", p.text.secondary))),
                )
                .child(line(status_text(format!(" {up}"), p.sidebar_ink)));
            stat.flex_none().w(px(exact + gaps + STAT_GAP)).child(value)
        }
    };
    stat.child(bounds_probe(&anchor)).into_any_element()
}

impl AppShell {
    pub fn render_status_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let tab = status_tab(&self.tabs);
        let source = tab_source(tab);
        // A new pane can borrow another tab's statistics, but never its detach button.
        let console_tab = tab
            .map(|tab| tab.id.clone())
            .filter(|id| self.tabs.active_id.as_ref() == Some(id))
            .filter(|id| self.is_libvirt_console(id) && self.can_send_special_key(id));
        let items = self.prefs.status_bar_items.clone();
        self.poll_host_stats(source.clone().ok().filter(|_| !items.is_empty()), cx);
        // Where each reading is painted: its tooltip's anchor, kept between frames.
        for (id, anchor) in &self.host_stats.anchors {
            if !items.iter().any(|item| item.id() == *id) {
                anchor.set(None);
            }
        }
        let anchors: Vec<AnchorBounds> = items
            .iter()
            .map(|item| {
                self.host_stats
                    .anchors
                    .entry(item.id())
                    .or_default()
                    .clone()
            })
            .collect();
        let content: AnyElement = match (&source, self.host_stats.current()) {
            (Err(reason), _) => muted(*reason, &theme),
            (Ok(_), _) if items.is_empty() => muted("No statistics selected", &theme),
            (Ok(_), None | Some(HostStatsState::Loading)) => {
                muted("Reading host statistics…", &theme)
            }
            (Ok(_), Some(HostStatsState::Unsupported)) => with_tooltip(
                "status-unsupported",
                muted("This host does not report statistics", &theme),
                "Muxus reads statistics with a short sh script over the SSH connection. This host did not run it, or never runs commands, so it was not asked; network devices and Windows servers have no POSIX shell.",
            ),
            (Ok(_), Some(HostStatsState::Error(message))) => with_tooltip(
                "status-error",
                muted("Statistics unavailable", &theme),
                message.clone(),
            ),
            (Ok(_), Some(HostStatsState::Ok { view, stale })) => {
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .flex_1()
                    .min_w_0()
                    // A reading without room wraps out of sight instead of being cut in half.
                    .flex_wrap()
                    .h(px(layout::STATUS_BAR_HEIGHT))
                    .overflow_hidden()
                    .opacity(if *stale { 0.55 } else { 1. });
                for (item, anchor) in items.iter().zip(anchors) {
                    match stat_parts(*item, view) {
                        Some(parts) => {
                            row = row.child(stat_element(*item, parts, anchor, &theme, window))
                        }
                        // Not in the row: nowhere on the bar.
                        None => anchor.set(None),
                    }
                }
                row.into_any_element()
            }
        };
        let mut bar = div()
            .id("status-bar")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .h(px(layout::STATUS_BAR_HEIGHT))
            .pl(px(12.))
            .pr(px(4.))
            // Part of the canvas, like the top bar: the sheets above end on their own edge.
            .bg(p.sidebar)
            .ui_font(12., 450.)
            .line_height(px(18.))
            .whitespace_nowrap()
            .overflow_hidden()
            // A press on the bar leaves the keyboard with the terminal (`keepFocusOnPress`).
            .keep_focus_on_press()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.menu = Some(ShellMenu::StatusBar {
                        position: event.position,
                    });
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .overflow_hidden()
                    .child(content),
            );
        if let Some(tab_id) = console_tab {
            bar = bar.child(self.detach_console_button(tab_id, cx));
        }
        bar.child(
            IconButton::new("status-bar-items", "TuneOutlined")
                .icon_size(16.)
                .padding(2.)
                .ink(p.text.secondary)
                .tooltip("Status bar items")
                .tooltip_placement(Placement::Top)
                .track_bounds(&self.anchors.status_items)
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    // MUI anchors this menu at the button's top-left corner.
                    let position = this
                        .anchors
                        .status_items
                        .get()
                        .map(|bounds| bounds.origin)
                        .unwrap_or_else(|| event.mouse_position().unwrap_or_default());
                    this.menu = Some(ShellMenu::StatusBar { position });
                    cx.notify();
                })),
        )
        .into_any_element()
    }

    /// `DetachConsole`: the libvirt profile starts virsh with its default
    /// escape, so the bar offers it by name beside the keys that type it.
    fn detach_console_button(&mut self, tab_id: String, cx: &mut Context<Self>) -> AnyElement {
        const GROUP: &str = "detach-console";
        let theme = *cx.theme();
        let p = theme.palette;
        let keys = console_escape_labels(&self.keybinding_overrides());
        let anchor = AnchorBounds::default();
        let lit =
            move |style: muxus_ui::gpui_kit::StyleRefinement| style.text_color(p.primary.main);
        let mut button = div()
            .id(GROUP)
            .group(GROUP)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(22.))
            .px(px(6.))
            .gap(px(6.))
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(p.sidebar_ink)
            .ui_font(12., 500.)
            .tab_stop_with_ripple(p.action.selected, true)
            .hover(move |style| style.bg(p.action.selected).text_color(p.primary.main))
            .tooltip(Tooltip::anchored(
                "Leave the serial console and keep the VM running",
                anchor.clone(),
                Placement::Top,
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.send_special_key(&tab_id, CONSOLE_ESCAPE.id, cx) {
                    this.focus_terminal(&tab_id, window, cx);
                }
            }))
            .child(icon("LinkOffOutlined", 15., p.sidebar_ink).group_hover(GROUP, lit))
            .child("Detach console");
        for (index, key) in keys.into_iter().enumerate() {
            let mut pair = div().flex().items_center().gap(px(6.));
            if index > 0 {
                pair = pair.child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.text.secondary)
                        .child("or"),
                );
            }
            button = button.child(
                pair.child(
                    menu::keycap(key, 10.5, &theme)
                        .px(px(4.))
                        .line_height(px(15.))
                        .text_color(p.sidebar_ink)
                        .group_hover(GROUP, lit),
                ),
            );
        }
        button.child(bounds_probe(&anchor)).into_any_element()
    }

    /// Tests: the readings on the bar's line at the last frame, in order, each
    /// with its width. A reading that wrapped out of sight starts below the
    /// line and is not among them.
    #[cfg(test)]
    pub fn status_bar_readings(&self) -> Vec<(StatusBarItem, f32)> {
        let Some(bar) = self.anchors.status_items.get() else {
            return Vec::new();
        };
        self.prefs
            .status_bar_items
            .iter()
            .filter_map(|item| {
                let bounds = self.host_stats.anchors.get(item.id())?.get()?;
                (bounds.origin.y < bar.origin.y + bar.size.height)
                    .then(|| (*item, f32::from(bounds.size.width)))
            })
            .collect()
    }

    /// The seam of the files package: the progress of the transfers no file
    /// browser on screen shows (`components/BackgroundTransferProgress.tsx`,
    /// which `App.tsx` mounts beside the shell while a transfer runs). It
    /// stands at the window's bottom left, over the status bar: a column of
    /// cards 360px wide (never wider than the window less 32px), 8px apart,
    /// 16px from the left and the bottom edge, 104px from the bottom while a
    /// local copy is being uploaded back; each card is paper of elevation 6
    /// with 12px corners around one `TransferProgress`, with the host's name
    /// and its cancel button. [`AppShell::feature_layers`] draws what this
    /// returns over the window, whether the status bar is shown or not.
    pub fn background_transfer_progress(&self) -> Option<AnyElement> {
        None
    }

    /// Poll `source` while the bar shows it; `None` stops polling.
    fn poll_host_stats(&mut self, source: Option<StatsSource>, cx: &mut Context<Self>) {
        let key = source.as_ref().map(StatsSource::key);
        if key == self.host_stats.key {
            return;
        }
        self.host_stats.key = key.clone();
        self.host_stats.task = None;
        let (Some(source), Some(key)) = (source, key) else {
            return;
        };
        let entry = self
            .host_stats
            .cache
            .entry(key.clone())
            .or_insert_with(|| StatsEntry {
                state: HostStatsState::Loading,
                latest: None,
            });
        if matches!(entry.state, HostStatsState::Unsupported) {
            return;
        }
        let backend = self.data.backend();
        let data = self.data.clone();
        self.host_stats.task = Some(cx.spawn(async move |this, cx| {
            loop {
                // A hidden window stops asking; showing it again starts over.
                let visible = this
                    .update(cx, |this, _| {
                        if !this.window_visible {
                            this.host_stats.key = None;
                        }
                        this.window_visible
                    })
                    .unwrap_or(false);
                if !visible {
                    return;
                }
                let response = match (&backend, &source) {
                    (Some(backend), StatsSource::Local) => backend.local_host_stats().await,
                    (Some(backend), StatsSource::Ssh(conn_id)) => {
                        backend.ssh_host_stats(conn_id).await
                    }
                    // A source with readings of its own (the demo's invented hosts,
                    // `DataSource::host_stats`) is read as the route is: once, a second
                    // later, then every few seconds. One without keeps the bar reading.
                    (None, source) => match data.host_stats(source.conn_id()) {
                        Some(response) => Ok(response),
                        None => return,
                    },
                };
                let Ok(Some(delay)) = this.update(cx, |this, cx| {
                    let delay = this.host_stats.store(&key, response, this.window_active);
                    cx.notify();
                    delay
                }) else {
                    return;
                };
                cx.background_executor().timer(delay).await;
            }
        }));
    }

    /// The bar's menu (the tune button, or a right click on the bar): which
    /// readings it shows, and hiding it.
    pub fn status_bar_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let mut paper = menu::paper(&theme);
        for item in STATUS_BAR_ITEMS {
            let shown = self.prefs.status_bar_items.contains(&item);
            paper = paper.child(
                MenuItem::new(item.label(), item.label())
                    .icon(if shown {
                        "CheckBox"
                    } else {
                        "CheckBoxOutlineBlank"
                    })
                    .icon_color(if shown {
                        theme.palette.primary.main
                    } else {
                        theme.palette.action.active
                    })
                    // Stays open, so several items can be switched in one go.
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.prefs.status_bar_items =
                            with_status_bar_item(&this.prefs.status_bar_items, item, !shown);
                        this.prefs_changed(cx);
                    })),
            );
        }
        paper.child(menu_divider(&theme)).child(
            MenuItem::new("hide-status-bar", "Hide status bar")
                .icon("VisibilityOffOutlined")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    this.prefs.show_status_bar = false;
                    this.prefs_changed(cx);
                    cx.notify();
                })),
        )
    }
}

fn muted(text: impl Into<SharedString>, theme: &Theme) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .child(status_text(text, theme.palette.text.secondary))
        .into_any_element()
}

fn with_tooltip(
    id: &'static str,
    content: AnyElement,
    tooltip: impl Into<SharedString>,
) -> AnyElement {
    let anchor = AnchorBounds::default();
    div()
        .id(id)
        .relative()
        .min_w_0()
        .overflow_hidden()
        .tooltip(Tooltip::anchored(tooltip, anchor.clone(), Placement::Top))
        .child(content)
        .child(bounds_probe(&anchor))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::api::{CpuTime, HostStatsSample, MemoryStats, NetworkStats};

    fn sample(idle: f64, total: f64, received: u64, uptime: f64) -> HostStatsResponse {
        HostStatsResponse::Ok {
            sampled_at: 0,
            sample: HostStatsSample {
                hostname: Some("web-01".into()),
                uptime_seconds: Some(uptime),
                cpu_time: Some(CpuTime { total, idle }),
                memory: Some(MemoryStats {
                    total_bytes: 8 << 30,
                    available_bytes: 6 << 30,
                    swap_total_bytes: None,
                    swap_free_bytes: None,
                }),
                network: Some(NetworkStats {
                    interface: "eth0".into(),
                    received_bytes: received,
                    sent_bytes: 0,
                }),
                ..Default::default()
            },
        }
    }

    #[test]
    fn polls_faster_until_rates_exist() {
        let mut poller = HostStatsPoller::default();
        assert_eq!(
            poller.store("local", Ok(sample(50., 100., 0, 10.)), true),
            Some(FIRST_RATE)
        );
        assert_eq!(
            poller.store("local", Ok(sample(80., 200., 2048, 12.)), true),
            Some(POLL)
        );
        poller.key = Some("local".into());
        let Some(HostStatsState::Ok { view, stale }) = poller.current() else {
            panic!("no reading");
        };
        assert!(!stale);
        assert_eq!(view.cpu, Some(0.7));
        assert_eq!(view.receive_rate, Some(1024.));
        // A gap of more than 30 s gives no rates.
        assert_eq!(
            poller.store("local", Ok(sample(90., 300., 4096, 50.)), true),
            Some(FIRST_RATE)
        );
    }

    #[test]
    fn keeps_the_last_reading_on_failure_and_stops_when_unsupported() {
        let mut poller = HostStatsPoller {
            key: Some("ssh:c1".into()),
            ..Default::default()
        };
        assert_eq!(
            poller.store("ssh:c1", Err(ApiError::internal("boom")), true),
            Some(RETRY)
        );
        assert!(matches!(poller.current(), Some(HostStatsState::Error(_))));
        poller.store("ssh:c1", Ok(sample(1., 2., 0, 1.)), true);
        poller.store("ssh:c1", Err(ApiError::internal("boom")), true);
        assert!(matches!(
            poller.current(),
            Some(HostStatsState::Ok { stale: true, .. })
        ));
        assert_eq!(
            poller.store(
                "ssh:c1",
                Ok(HostStatsResponse::Unsupported {
                    message: "no shell".into()
                }),
                true
            ),
            None
        );
        assert!(matches!(
            poller.current(),
            Some(HostStatsState::Unsupported)
        ));
    }

    /// `unfocused-polling.test.ts`, "status bar": the host is read every 3
    /// seconds while the window has the focus and every 15 while it has not;
    /// the second reading still comes after a second, so rates appear.
    #[test]
    fn reads_the_host_less_often_while_the_window_is_not_focused() {
        let mut poller = HostStatsPoller::default();
        let first = |poller: &mut HostStatsPoller, key: &str, focused: bool| {
            poller.store(key, Ok(sample(50., 100., 0, 10.)), focused)
        };
        let second = |poller: &mut HostStatsPoller, key: &str, focused: bool| {
            poller.store(key, Ok(sample(80., 200., 2048, 11.)), focused)
        };
        assert_eq!(first(&mut poller, "ssh:in-front", true), Some(FIRST_RATE));
        assert_eq!(second(&mut poller, "ssh:in-front", true), Some(POLL));
        assert_eq!(first(&mut poller, "ssh:behind", false), Some(FIRST_RATE));
        assert_eq!(
            second(&mut poller, "ssh:behind", false),
            Some(UNFOCUSED_POLL)
        );
        assert_eq!(
            (FIRST_RATE, POLL, UNFOCUSED_POLL),
            (
                Duration::from_secs(1),
                Duration::from_secs(3),
                Duration::from_secs(15)
            )
        );
    }

    fn tab_mut<'a>(tabs: &'a mut TabsState, id: &str) -> &'a mut TerminalTab {
        tabs.tabs.iter_mut().find(|tab| tab.id == id).unwrap()
    }

    #[test]
    fn says_why_a_tab_has_no_statistics() {
        assert_eq!(tab_source(None), Err("No session in this tab"));
        let mut tabs = TabsState::default();
        let blank = tabs.open_empty();
        assert_eq!(tab_source(tabs.tab(&blank)), Err("No session in this tab"));
        let telnet = tabs.open(muxus_app::model::telnet_profile("router", 23), "router");
        assert_eq!(
            tab_source(tabs.tab(&telnet)),
            Err("Statistics are shown for SSH and local sessions")
        );
        let ssh = tabs.open(muxus_app::model::ssh_profile("web-01"), "web-01");
        tab_mut(&mut tabs, &ssh).status = TabStatus::Connecting;
        assert_eq!(tab_source(tabs.tab(&ssh)), Err("Not connected"));
        tab_mut(&mut tabs, &ssh).status = TabStatus::Connected;
        assert_eq!(tab_source(tabs.tab(&ssh)), Err("Not connected"));
        tab_mut(&mut tabs, &ssh).conn_id = Some("c1".into());
        assert_eq!(
            tab_source(tabs.tab(&ssh)),
            Ok(StatsSource::Ssh("c1".into()))
        );
        let system = tab_mut(&mut tabs, &ssh);
        system.system_open_ssh = Some(true);
        system.sftp_available = Some(false);
        assert_eq!(
            tab_source(tabs.tab(&ssh)),
            Err("Statistics are not available for this system OpenSSH session")
        );
        let local = tabs.open(muxus_app::model::local_profile(), "bash");
        tab_mut(&mut tabs, &local).status = TabStatus::Connected;
        assert_eq!(tab_source(tabs.tab(&local)), Ok(StatsSource::Local));
        assert_eq!(StatsSource::Local.key(), "local");
        assert_eq!(StatsSource::Ssh("c1".into()).key(), "ssh:c1");
    }

    /// `StatusBarContent`: a pane that still asks what to show stands for the
    /// session it was added beside.
    #[test]
    fn a_pane_that_still_asks_stands_for_the_session_beside_it() {
        use muxus_app::state::tab_state::NewPane;
        use muxus_app::state::workspace_layout::PaneDirection;

        let mut tabs = TabsState::default();
        let session = tabs.open(muxus_app::model::ssh_profile("web-01"), "web-01");
        let asking = tabs.open(muxus_app::model::ssh_profile("web-01"), "web-01");
        assert_eq!(status_tab(&tabs).map(|tab| tab.id.as_str()), Some(&*asking));
        tab_mut(&mut tabs, &asking).new_pane = Some(NewPane {
            group: String::new(),
            source: session.clone(),
            direction: PaneDirection::Right,
        });
        assert_eq!(
            status_tab(&tabs).map(|tab| tab.id.as_str()),
            Some(&*session)
        );
        // Its session gone, the pane speaks for itself.
        tab_mut(&mut tabs, &asking)
            .new_pane
            .as_mut()
            .unwrap()
            .source = "gone".into();
        assert_eq!(status_tab(&tabs).map(|tab| tab.id.as_str()), Some(&*asking));
    }

    #[test]
    fn describes_items_like_the_client() {
        let HostStatsResponse::Ok { sample, .. } = sample(50., 100., 0, 3_700.) else {
            unreachable!()
        };
        let view = host_stats_view(&timed_sample(sample, 0), None);
        let memory = stat_parts(StatusBarItem::Memory, &view).unwrap();
        assert!(matches!(memory.value, StatValue::Ink(ref text) if text == "2 GB / 8 GB"));
        assert_eq!(memory.tooltip, "Memory 2 GB used of 8 GB, 6 GB available");
        let cpu = stat_parts(StatusBarItem::Cpu, &view).unwrap();
        assert!(matches!(cpu.value, StatValue::Ink(ref text) if text == "…"));
        assert_eq!(cpu.tooltip, "Measuring CPU usage…");
        assert_eq!(memory.flex, StatFlex::Fixed);
        // The names are what gives way: the host's down to 80px, the system's to nothing.
        let host = stat_parts(StatusBarItem::Hostname, &view).unwrap();
        assert_eq!(host.flex, StatFlex::Hostname);
        assert!(matches!(host.value, StatValue::Ink(ref text) if text == "web-01"));
        assert!(stat_parts(StatusBarItem::Os, &view).is_none());
        let up = stat_parts(StatusBarItem::Uptime, &view).unwrap();
        assert!(matches!(up.value, StatValue::Ink(ref text) if text == "1h 1m"));
        assert!(stat_parts(StatusBarItem::Disk, &view).is_none());
        assert!(stat_parts(StatusBarItem::Users, &view).is_none());
    }
}
