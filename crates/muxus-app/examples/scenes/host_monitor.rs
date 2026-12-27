//! The host monitor on fixed readings (the hosts and numbers of the reference capture,
//! `host-monitor.png`), on a sandboxed backend. Nothing is dialed and nothing touches
//! the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes host_monitor
//! ```
//!
//! `MUXUS_THEME=dark` for the dark variant. `MUXUS_SCENE` picks what is shown:
//! `default` (the reference: four connected hosts), `notes` (rows that have no numbers,
//! and why), `wide` (every column, so the numbers scroll sideways), `empty` (no host
//! connected), `stats` (the statistics pane of one host, as it stands beside a
//! terminal).
//!
//! And with something open or moved, as a click would leave it: `interval` (the list of
//! the interval field), `columns` (the Columns menu), `keep` (the list of Keep
//! connected), `kept` (cache-01 kept: its pin, the count on the button) and
//! `keep-ticked` (the same with the list open), `row-menu` (the menu under the "…" of
//! web-01), `row-context` (the same menu where the pointer pressed, at `MUXUS_AT=x,y`),
//! `wide-scrolled` and `wide-end` (every column, scrolled sideways by 300px and all the
//! way).

use std::collections::HashMap;

use crate::support::scene;

use muxus_app::features::host_monitor::columns::MONITOR_COLUMNS;
use muxus_app::features::host_monitor::keep::{KeptHostState, KeptHostStatus};
use muxus_app::features::host_monitor::stats_pane::{
    HostStatsPane, HostStatsReadings, HostStatsSource,
};
use muxus_app::features::host_monitor::view::{
    HostMonitorView, MonitorCatalog, MonitorInput, MonitorPrefs, MonitorTab,
};
use muxus_core::api::{
    CpuTime, DiskIoStats, DiskStats, HostGpuSample, HostStatsResponse, HostStatsSample,
    MemoryStats, NetworkStats, OpenSshMetadataPatch,
};
use muxus_core::host_monitor::{
    HostMonitorServerMessage, MonitoredHost, MonitoredHostKind, MonitoredHostState,
};
use muxus_core::js::Patch;
use muxus_ui::gpui_kit::{
    AnyView, AppContext, Context, IntoElement, ParentElement, Render, Styled, Window, div, point,
    px,
};
use muxus_ui::theme::{ActiveTheme, sheet};

const GIB: f64 = 1024. * 1024. * 1024.;
const KB: f64 = 1024.;
const MB: f64 = 1024. * 1024.;
/// Seconds between the two readings the rates come from.
const BETWEEN: f64 = 5.;

/// The icons `hack/demo-hosts.mjs` gives the hosts the capture connects to.
const ICONS: [(&str, &str); 4] = [
    ("web-01", "debian"),
    ("web-02", "debian"),
    ("cache-01", "ubuntu"),
    ("build-01", "ubuntu"),
];

/// What one row of the reference shows.
struct Shown {
    alias: &'static str,
    user: &'static str,
    host: &'static str,
    latency_ms: Option<u64>,
    cpu: f64,
    load: f64,
    memory: f64,
    disk: f64,
    /// Bytes per second: read, written, received, sent.
    rates: [f64; 4],
}

const LOCAL: Shown = Shown {
    alias: "",
    user: "",
    host: "",
    latency_ms: None,
    cpu: 0.10,
    load: 0.62,
    memory: 0.61,
    disk: 0.45,
    rates: [27.8 * KB, 10.4 * KB, 46.4 * KB, 11.6 * KB],
};

const REMOTE: [Shown; 4] = [
    Shown {
        alias: "web-01",
        user: "deploy",
        host: "web-01.prod.internal",
        latency_ms: Some(16),
        cpu: 0.23,
        load: 0.31,
        memory: 0.61,
        disk: 0.46,
        rates: [MB, 2.2 * MB, 1.7 * MB, 2.5 * MB],
    },
    Shown {
        alias: "web-02",
        user: "deploy",
        host: "web-02.prod.internal",
        latency_ms: Some(16),
        cpu: 0.19,
        load: 0.24,
        memory: 0.66,
        disk: 0.44,
        rates: [882. * KB, 1.9 * MB, 1.4 * MB, 2.1 * MB],
    },
    Shown {
        alias: "cache-01",
        user: "deploy",
        host: "cache-01.prod.internal",
        latency_ms: Some(30),
        cpu: 0.05,
        load: 0.08,
        memory: 0.28,
        disk: 0.28,
        rates: [244. * KB, 531. * KB, 406. * KB, 590. * KB],
    },
    Shown {
        alias: "build-01",
        user: "ci",
        host: "build-01.lab.internal",
        latency_ms: Some(30),
        cpu: 0.50,
        load: 7.90,
        memory: 0.47,
        disk: 0.53,
        rates: [3.6 * MB, 767. * KB, 6.1 * MB, 853. * KB],
    },
];

fn remote_id(shown: &Shown) -> String {
    format!("ssh::{}@{}:22", shown.user, shown.host)
}

fn remote_host(index: usize, shown: &Shown) -> MonitoredHost {
    MonitoredHost {
        id: remote_id(shown),
        kind: MonitoredHostKind::Ssh,
        conn_ids: vec![format!("conn-{index}")],
        target: Some(shown.alias.into()),
        profile_id: None,
        use_config: None,
        host: Some(shown.host.into()),
        port: Some(22),
        user: Some(shown.user.into()),
        system_open_ssh: None,
    }
}

/// The reading `seconds` after the first one.
fn sample(shown: &Shown, seconds: f64) -> HostStatsSample {
    let counted = |rate: f64| (1_000_000_000. + rate * seconds) as u64;
    let ticks = 10_000. + 200. * seconds;
    HostStatsSample {
        hostname: Some(if shown.alias.is_empty() {
            "workstation".into()
        } else {
            shown.host.into()
        }),
        os: Some("Debian GNU/Linux 12 (bookworm)".into()),
        kernel: Some("Linux 6.1.0-28-amd64".into()),
        uptime_seconds: Some(1_052_000. + seconds),
        cpu_time: Some(CpuTime {
            total: ticks,
            idle: ticks * (1. - shown.cpu),
        }),
        cores: Some(8),
        load_average: Some([shown.load, shown.load * 0.8, shown.load * 0.6]),
        memory: Some(MemoryStats {
            total_bytes: (16. * GIB) as u64,
            available_bytes: (16. * GIB * (1. - shown.memory)) as u64,
            swap_total_bytes: Some((2. * GIB) as u64),
            swap_free_bytes: Some((1.5 * GIB) as u64),
        }),
        network: Some(NetworkStats {
            interface: "eth0".into(),
            received_bytes: counted(shown.rates[2]),
            sent_bytes: counted(shown.rates[3]),
        }),
        users: Some(vec!["deploy".into()]),
        disk: Some(DiskStats {
            mount: "/".into(),
            total_bytes: (100. * GIB) as u64,
            used_bytes: (100. * GIB * shown.disk) as u64,
            available_bytes: (100. * GIB * (1. - shown.disk)) as u64,
        }),
        disk_io: Some(DiskIoStats {
            read_bytes: counted(shown.rates[0]),
            written_bytes: counted(shown.rates[1]),
        }),
        gpus: (shown.alias == "build-01").then(|| {
            vec![HostGpuSample {
                index: 0,
                name: Some("RTX 4090".into()),
                utilization: Some(0.72),
                memory_used_bytes: Some((9. * GIB) as u64),
                memory_total_bytes: Some((24. * GIB) as u64),
                temperature_celsius: Some(64.),
            }]
        }),
    }
}

/// Two readings of a host, so that it has rates.
fn readings(id: &str, shown: &Shown) -> [HostMonitorServerMessage; 2] {
    [0., BETWEEN].map(|seconds| HostMonitorServerMessage::Sample {
        id: id.into(),
        sampled_at: 0,
        sample: sample(shown, seconds),
        latency_ms: shown.latency_ms,
    })
}

fn state(
    shown: &Shown,
    state: MonitoredHostState,
    message: Option<&str>,
) -> HostMonitorServerMessage {
    HostMonitorServerMessage::State {
        id: remote_id(shown),
        state,
        message: message.map(str::to_string),
    }
}

/// What the stream says in a scene.
fn messages(scene: &str) -> Vec<HostMonitorServerMessage> {
    let mut hosts = vec![MonitoredHost::local()];
    if scene != "empty" {
        hosts.extend(
            REMOTE
                .iter()
                .enumerate()
                .map(|(index, shown)| remote_host(index, shown)),
        );
    }
    let mut messages = vec![HostMonitorServerMessage::Hosts { hosts }];
    messages.extend(readings("local", &LOCAL));
    if scene == "empty" {
        return messages;
    }
    if scene != "notes" {
        for shown in &REMOTE {
            messages.extend(readings(&remote_id(shown), shown));
        }
        return messages;
    }
    // One host of each kind that has no numbers, and one whose numbers are old.
    messages.push(state(&REMOTE[0], MonitoredHostState::Idle, None));
    messages.push(state(&REMOTE[1], MonitoredHostState::Unsupported, None));
    messages.extend(readings(&remote_id(&REMOTE[2]), &REMOTE[2]));
    messages.push(state(
        &REMOTE[2],
        MonitoredHostState::Error,
        Some("Channel open failure"),
    ));
    messages
}

/// The monitor where the reference has it: in the pane under the tab strip, on the
/// window's canvas.
struct Pane {
    view: AnyView,
    /// The pane's width with its hairlines.
    width: f32,
    /// Drawn on the sheet of a tool beside a terminal.
    sheet: bool,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let mut pane = div()
            .absolute()
            .left(px(47.))
            .top(px(96.))
            .w(px(self.width))
            .h(px(752.))
            .border_1()
            .border_color(p.sidebar_edge)
            .rounded(px(sheet::RADIUS))
            .overflow_hidden();
        if self.sheet {
            pane = pane.bg(p.sidebar_sheet);
        }
        div()
            .size_full()
            .bg(p.sidebar)
            .child(pane.child(self.view.clone()))
    }
}

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let (backend, runtime) = scene::demo_backend(scratch.path());
    let catalog = runtime.block_on(async {
        for (alias, icon) in ICONS {
            let patch = OpenSshMetadataPatch {
                icon: Patch::Set(icon.into()),
                ..OpenSshMetadataPatch::default()
            };
            backend
                .patch_ssh_host_metadata(alias, patch)
                .await
                .expect("give the demo host its icon");
        }
        let config = backend.ssh_config().await.expect("read the demo hosts");
        let saved = backend.saved_hosts().await.expect("read the saved hosts");
        MonitorCatalog {
            ssh_hosts: config.hosts,
            saved_profiles: saved.profiles,
            files: config.files,
            root_file: Some(config.path),
        }
    });
    let scene = scene::scene("default");
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let backend = backend.clone();
            scene::open(cx, move |window, cx| {
                if scene == "stats" {
                    let pane = cx.new(|cx| {
                        let mut readings = HostStatsReadings::default();
                        for seconds in [0., BETWEEN] {
                            let answer = HostStatsResponse::Ok {
                                sampled_at: 0,
                                sample: sample(&REMOTE[0], seconds),
                            };
                            readings.store(Ok(answer), true);
                        }
                        let mut pane = HostStatsPane::new(backend);
                        pane.show(HostStatsSource::Ssh("conn-0".into()), readings, cx);
                        pane
                    });
                    let pane = Pane {
                        view: pane.into(),
                        width: 422.,
                        sheet: true,
                    };
                    return cx.new(|_| pane).into();
                }
                let mut prefs = MonitorPrefs::default();
                let mut kept = HashMap::new();
                match scene.as_str() {
                    "wide" | "wide-scrolled" | "wide-end" => {
                        prefs.columns = MONITOR_COLUMNS.to_vec();
                    }
                    "kept" | "keep-ticked" => {
                        prefs.kept_hosts = vec!["ssh:cache-01".into()];
                        kept.insert(
                            "ssh:cache-01".to_string(),
                            KeptHostState::new(KeptHostStatus::Connected),
                        );
                    }
                    "notes" => {
                        prefs.kept_hosts = vec![
                            "ssh:db-01".into(),
                            "ssh:bastion".into(),
                            "ssh:lab-leaf-01".into(),
                            "target:admin@198.51.100.7".into(),
                        ];
                        kept.insert(
                            "ssh:db-01".to_string(),
                            KeptHostState::new(KeptHostStatus::Connecting),
                        );
                        kept.insert(
                            "ssh:bastion".to_string(),
                            KeptHostState::with_message(KeptHostStatus::SignIn, "Sign-in needed"),
                        );
                        kept.insert(
                            "ssh:lab-leaf-01".to_string(),
                            KeptHostState::with_message(
                                KeptHostStatus::Failed,
                                "connect ECONNREFUSED 10.0.4.12:22",
                            ),
                        );
                        kept.insert(
                            "target:admin@198.51.100.7".to_string(),
                            KeptHostState::with_message(
                                KeptHostStatus::Failed,
                                "The connection was lost.",
                            ),
                        );
                    }
                    _ => {}
                }
                let input = MonitorInput {
                    // Not shown as far as the backend goes: the readings are the scene's.
                    visible: false,
                    prefs,
                    // Every host has the tab its session runs in, as in the reference.
                    tabs: (0..REMOTE.len())
                        .map(|index| MonitorTab {
                            id: format!("tab-{index}"),
                            conn_id: Some(format!("conn-{index}")),
                            plain_local: false,
                        })
                        .collect(),
                    ..MonitorInput::default()
                };
                let view = cx.new(|cx| {
                    let mut view = HostMonitorView::new(backend, input, window, cx);
                    view.kept()
                        .clone()
                        .update(cx, |hosts, cx| hosts.set_states(kept, cx));
                    view.set_catalog(catalog, cx);
                    for message in messages(&scene) {
                        view.receive(message, cx);
                    }
                    view.set_live(true, cx);
                    let web = remote_id(&REMOTE[0]);
                    match scene.as_str() {
                        "interval" => view.open_interval_menu(cx),
                        "columns" => view.open_columns_menu(cx),
                        "keep" | "keep-ticked" => view.open_keep_connected(window, cx),
                        "row-menu" => view.open_row_menu(&web, cx),
                        "row-context" => {
                            let (x, y) = scene::at().unwrap_or((700., 213.));
                            view.open_row_menu_at(&web, point(px(x), px(y)), cx);
                        }
                        "wide-scrolled" => view.scroll_sideways_to(300., cx),
                        "wide-end" => view.scroll_sideways_to(f32::MAX, cx),
                        _ => {}
                    }
                    view
                });
                let pane = Pane {
                    view: view.into(),
                    width: 1367.,
                    sheet: false,
                };
                cx.new(|_| pane).into()
            });
        });
    drop(runtime);
}
