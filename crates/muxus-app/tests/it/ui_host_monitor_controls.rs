//! The host monitor's controls, in a headless window on fixed readings: each menu and
//! popover is opened by a press on what opens it and worked with the pointer, the sideways
//! scrollbar is dragged and pressed, and the meters, the buttons of a row and the tooltips
//! take the time upstream gives them. No host is asked.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AppContext, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement,
    Pixels, Point, Render, Styled, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use muxus_app::features::host_monitor::columns::{
    DEFAULT_MONITOR_COLUMNS, MONITOR_COLUMNS, MonitorColumn,
};
use muxus_app::features::host_monitor::stats_pane::{
    HostStatsPane, HostStatsReadings, HostStatsSource,
};
use muxus_app::features::host_monitor::view::{
    ACTIONS_FADE_MS, ACTIONS_OPACITY, HostMonitorEvent, HostMonitorView, MonitorCatalog,
    MonitorInput, MonitorMenu, MonitorPrefs, MonitorTab, SIDEWAYS_SCROLLBAR,
};
use muxus_core::api::{CpuTime, DiskStats, HostStatsResponse, HostStatsSample, MemoryStats};
use muxus_core::host_monitor::{HostMonitorServerMessage, MonitoredHost, MonitoredHostKind};
use muxus_session::{Backend, BackendOptions, RuntimeChoice};
use muxus_ui::widgets::focus::tab_order;
use muxus_ui::widgets::meter::METER_EASE_MS;
use muxus_ui::widgets::scrollbar::PAGE_FRACTION;
use muxus_ui::widgets::transition::{ease, ease_out};

use crate::support::allow_backend_threads;

const GIB: f64 = 1024. * 1024. * 1024.;

/// The hosts of the sidebar; the first two are connected.
const CONFIG: &str = "Host web-01\n  HostName web-01.prod.internal\n  User deploy\n\n\
                      Host cache-01\n  HostName cache-01.prod.internal\n  User deploy\n\n\
                      Host db-01\n  HostName db-01.prod.internal\n  User postgres\n";
const WEB: &str = "ssh::deploy@web-01.prod.internal:22";
const CACHE: &str = "ssh::deploy@cache-01.prod.internal:22";

/// A backend that reads the hosts above and nothing of this computer's.
struct Sandbox {
    backend: Backend,
    runtime: tokio::runtime::Runtime,
    _scratch: tempfile::TempDir,
}

fn sandbox() -> Sandbox {
    let scratch = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = scratch.path().join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::write(home.join(".ssh/config"), CONFIG).unwrap();
    let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime
        .block_on(Backend::start(options))
        .expect("the backend starts");
    Sandbox {
        backend,
        runtime,
        _scratch: scratch,
    }
}

fn connected(alias: &str, user: &str) -> MonitoredHost {
    let host = format!("{alias}.prod.internal");
    MonitoredHost {
        id: format!("ssh::{user}@{host}:22"),
        kind: MonitoredHostKind::Ssh,
        conn_ids: vec![format!("conn-{alias}")],
        target: Some(alias.into()),
        profile_id: None,
        use_config: None,
        host: Some(host),
        port: Some(22),
        user: Some(user.into()),
        system_open_ssh: None,
    }
}

/// What a host says of itself `seconds` after its first reading, with `memory` of its
/// memory in use.
fn sample(memory: f64, seconds: f64) -> HostStatsSample {
    let ticks = 10_000. + 200. * seconds;
    HostStatsSample {
        hostname: Some("host".into()),
        os: Some("Debian GNU/Linux 12 (bookworm)".into()),
        kernel: Some("Linux 6.1.0-28-amd64".into()),
        uptime_seconds: Some(1_052_000. + seconds),
        cpu_time: Some(CpuTime {
            total: ticks,
            idle: ticks * 0.75,
        }),
        cores: Some(8),
        load_average: Some([0.5, 0.4, 0.3]),
        memory: Some(MemoryStats {
            total_bytes: (16. * GIB) as u64,
            available_bytes: (16. * GIB * (1. - memory)) as u64,
            swap_total_bytes: Some((2. * GIB) as u64),
            swap_free_bytes: Some(GIB as u64),
        }),
        users: Some(vec!["deploy".into()]),
        disk: Some(DiskStats {
            mount: "/".into(),
            total_bytes: (100. * GIB) as u64,
            used_bytes: (40. * GIB) as u64,
            available_bytes: (60. * GIB) as u64,
        }),
        ..HostStatsSample::default()
    }
}

fn reading(id: &str, memory: f64, seconds: f64) -> HostMonitorServerMessage {
    HostMonitorServerMessage::Sample {
        id: id.into(),
        sampled_at: 0,
        sample: sample(memory, seconds),
        latency_ms: (id != "local").then_some(16),
    }
}

/// What the monitor asked of its window.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Prefs(MonitorPrefs),
    Tab(String),
    LocalTerminal,
    Session(String),
    Environments(String),
    Prompt,
}

/// The window's root: Tab walks what is in it, as in the main window.
struct Root {
    view: Entity<HostMonitorView>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tab_order(div().size_full().child(self.view.clone()))
    }
}

struct Monitor {
    cx: VisualTestContext,
    view: Entity<HostMonitorView>,
    seen: Rc<RefCell<Vec<Seen>>>,
    _sandbox: Sandbox,
}

impl Monitor {
    fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.seen.borrow_mut())
    }

    fn menu(&mut self) -> Option<MonitorMenu> {
        self.view.read_with(&self.cx, |view, _| view.open_menu())
    }

    fn prefs(&mut self) -> MonitorPrefs {
        self.view
            .read_with(&self.cx, |view, _| view.prefs().clone())
    }

    /// How far the numbers are scrolled sideways, and how far they go.
    fn sideways(&mut self) -> (f32, f32) {
        self.view
            .read_with(&self.cx, |view, _| view.sideways_scroll())
    }

    fn tooltips(&mut self) -> bool {
        self.view
            .read_with(&self.cx, |view, _| view.tooltips().open())
    }

    fn at(&mut self, name: &str) -> Bounds<Pixels> {
        self.find(name).unwrap_or_else(|| panic!("{name} is drawn"))
    }

    fn find(&mut self, name: &str) -> Option<Bounds<Pixels>> {
        self.cx
            .debug_bounds(Box::leak(name.to_string().into_boxed_str()))
    }

    fn press(&mut self, name: &str) {
        let bounds = self.at(name);
        self.click(bounds.center());
    }

    fn click(&mut self, position: Point<Pixels>) {
        self.cx.simulate_click(position, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn other_button(&mut self, position: Point<Pixels>) {
        let none = Modifiers::none();
        self.cx
            .simulate_mouse_down(position, MouseButton::Right, none);
        self.cx
            .simulate_mouse_up(position, MouseButton::Right, none);
        self.cx.run_until_parked();
    }

    fn point_at(&mut self, position: Point<Pixels>) {
        self.cx
            .simulate_mouse_move(position, None, Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Where nothing of the monitor is: under its rows.
    fn point_away(&mut self) {
        self.point_at(point(px(300.), px(700.)));
    }

    fn wait(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }
}

/// The monitor as a window's root, `width` px wide, on fixed readings of this computer,
/// web-01 (which has a tab) and cache-01.
fn monitor(cx: &mut TestAppContext, prefs: MonitorPrefs, width: f32) -> Monitor {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let config = sandbox
        .runtime
        .block_on(sandbox.backend.ssh_config())
        .expect("the hosts are read");
    let catalog = MonitorCatalog {
        ssh_hosts: config.hosts,
        files: config.files,
        root_file: Some(config.path),
        ..MonitorCatalog::default()
    };
    let input = MonitorInput {
        // Not shown as far as the backend goes: the readings are the test's.
        visible: false,
        prefs,
        tabs: vec![MonitorTab {
            id: "tab-web".into(),
            conn_id: Some("conn-web-01".into()),
            plain_local: false,
        }],
        ..MonitorInput::default()
    };
    let backend = sandbox.backend.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| {
            fixed(
                HostMonitorView::new(backend, input, window, cx),
                catalog,
                cx,
            )
        });
        Root { view }
    });
    let view = window
        .root(cx)
        .expect("the window has its root")
        .read_with(cx, |root, _| root.view.clone());
    let seen: Rc<RefCell<Vec<Seen>>> = Rc::default();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.update(|_, cx| {
        let seen = seen.clone();
        cx.subscribe(&view, move |_, event: &HostMonitorEvent, _| {
            seen.borrow_mut().push(match event {
                HostMonitorEvent::PrefsChanged(prefs) => Seen::Prefs(prefs.clone()),
                HostMonitorEvent::ActivateTab(tab) => Seen::Tab(tab.clone()),
                HostMonitorEvent::OpenLocalTerminal => Seen::LocalTerminal,
                HostMonitorEvent::OpenSession { label, .. } => Seen::Session(label.clone()),
                HostMonitorEvent::ShowEnvironments(host) => Seen::Environments(host.key.clone()),
                HostMonitorEvent::Prompt { .. } => Seen::Prompt,
            });
        })
        .detach();
    });
    cx.simulate_resize(size(px(width), px(880.)));
    cx.run_until_parked();
    // The table is laid out for the width it was painted at last: once more for this one.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    Monitor {
        cx,
        view,
        seen,
        _sandbox: sandbox,
    }
}

/// The monitor on fixed readings, with nothing to dial.
fn fixed(
    mut view: HostMonitorView,
    catalog: MonitorCatalog,
    cx: &mut Context<HostMonitorView>,
) -> HostMonitorView {
    // Nothing is dialed for a host that is ticked.
    view.kept()
        .clone()
        .update(cx, |hosts, cx| hosts.set_states(HashMap::new(), cx));
    view.set_catalog(catalog, cx);
    view.receive(
        HostMonitorServerMessage::Hosts {
            hosts: vec![
                MonitoredHost::local(),
                connected("web-01", "deploy"),
                connected("cache-01", "deploy"),
            ],
        },
        cx,
    );
    for id in ["local", WEB, CACHE] {
        for seconds in [0., 5.] {
            view.receive(reading(id, 0.25, seconds), cx);
        }
    }
    view.set_live(true, cx);
    view
}

fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.)
}

fn about(a: f32, b: f32) -> bool {
    (a - b).abs() < 2e-3
}

#[gpui::test]
fn the_interval_field_opens_its_list_and_an_option_sets_the_interval(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    assert_eq!(monitor.menu(), None);
    let field = monitor.at("monitor-interval");
    monitor.press("monitor-interval");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Interval));

    // The list of a select field: under the field, centred on it and no narrower.
    let list = monitor.at("monitor-interval-menu");
    assert!(near(list.top(), field.bottom()), "{list:?} under {field:?}");
    assert!(near(list.center().x, field.center().x));
    assert!(list.size.width >= field.size.width - px(1.));
    // Five options of 13px type on a line of its own and 6px above and below it.
    let options = [2_000, 5_000, 10_000, 30_000, 60_000].map(|ms| format!("monitor-interval-{ms}"));
    let tops: Vec<f32> = options
        .iter()
        .map(|option| f32::from(monitor.at(option).top()))
        .collect();
    for pair in tops.windows(2) {
        assert!((pair[1] - pair[0] - 31.5).abs() <= 0.5, "{tops:?}");
    }
    assert!(near(list.size.height, px(5. * 31.5 + 2. * 8. + 2.)));

    monitor.press("monitor-interval-10000");
    assert_eq!(monitor.menu(), None);
    let chosen = MonitorPrefs {
        interval_ms: 10_000,
        ..MonitorPrefs::default()
    };
    assert_eq!(monitor.take(), [Seen::Prefs(chosen.clone())]);
    assert_eq!(monitor.prefs(), chosen);

    // The option in use changes nothing, and neither does a press beside the list.
    monitor.press("monitor-interval");
    monitor.press("monitor-interval-10000");
    assert_eq!(monitor.menu(), None);
    monitor.press("monitor-interval");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Interval));
    monitor.point_away();
    monitor.click(point(px(300.), px(700.)));
    assert_eq!(monitor.menu(), None);
    assert_eq!(monitor.take(), []);
}

#[gpui::test]
fn the_columns_menu_ticks_columns_in_and_out_and_stays_open(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let button = monitor.at("monitor-columns");
    monitor.press("monitor-columns");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Columns));

    // Under the button, from its left edge where the window has the room: here it ends
    // 16px before the window does.
    let list = monitor.at("monitor-columns-menu");
    assert!(
        near(list.top(), button.bottom()),
        "{list:?} under {button:?}"
    );
    assert!(button.left() + list.size.width > px(1420. - 16.));
    assert!(near(list.right(), px(1420. - 16.)), "{list:?}");
    // Every column has an entry: its name over what it shows, 43.22px from the next.
    let tops: Vec<f32> = MONITOR_COLUMNS
        .iter()
        .map(|column| f32::from(monitor.at(&format!("monitor-column-{}", column.id())).top()))
        .collect();
    let pitch = (tops[tops.len() - 1] - tops[0]) / (tops.len() - 1) as f32;
    assert!((pitch - 43.22).abs() < 0.05, "{tops:?}");
    for (index, top) in tops.iter().enumerate() {
        assert!(
            (top - tops[0] - index as f32 * 43.22).abs() <= 0.5,
            "{tops:?}"
        );
    }

    // A tick puts the column where it belongs among the others, and the menu stays.
    assert!(!DEFAULT_MONITOR_COLUMNS.contains(&MonitorColumn::Swap));
    monitor.press("monitor-column-swap");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Columns));
    let columns = monitor.prefs().columns;
    let memory = columns
        .iter()
        .position(|column| *column == MonitorColumn::Memory)
        .expect("memory is shown");
    assert_eq!(columns.get(memory + 1), Some(&MonitorColumn::Swap));
    assert_eq!(columns.len(), DEFAULT_MONITOR_COLUMNS.len() + 1);
    assert_eq!(
        monitor.take(),
        [Seen::Prefs(MonitorPrefs {
            columns,
            ..MonitorPrefs::default()
        })]
    );
    assert!(monitor.find(&format!("monitor-cell-swap-{WEB}")).is_some());

    // The same press takes it out again.
    monitor.press("monitor-column-swap");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Columns));
    assert_eq!(monitor.take(), [Seen::Prefs(MonitorPrefs::default())]);
    assert!(monitor.find(&format!("monitor-cell-swap-{WEB}")).is_none());

    monitor.click(point(px(300.), px(700.)));
    assert_eq!(monitor.menu(), None);
}

#[gpui::test]
fn keep_connected_lists_the_saved_hosts_narrows_them_and_ticks_one(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let button = monitor.at("monitor-keep");
    monitor.press("monitor-keep");
    assert_eq!(monitor.menu(), Some(MonitorMenu::KeepConnected));

    // Under the button, their right edges in line; 340px wide.
    let popover = monitor.at("monitor-keep-popover");
    assert!(
        near(popover.top(), button.bottom()),
        "{popover:?} under {button:?}"
    );
    assert!(near(popover.right(), button.right()));
    assert!(near(popover.size.width, px(340.)));
    for host in ["web-01", "cache-01", "db-01"] {
        assert!(monitor.find(&format!("monitor-keep-ssh:{host}")).is_some());
    }
    assert!(monitor.find("monitor-keep-none").is_none());

    // The field has the keyboard as the list opens: what is typed narrows the list.
    monitor.cx.simulate_input("web");
    monitor.cx.run_until_parked();
    assert!(monitor.find("monitor-keep-ssh:web-01").is_some());
    assert!(monitor.find("monitor-keep-ssh:cache-01").is_none());
    assert!(monitor.find("monitor-keep-ssh:db-01").is_none());

    // A press anywhere on a host's line ticks it; the list stays for the next one.
    let line = monitor.at("monitor-keep-ssh:web-01");
    monitor.click(point(line.right() - px(24.), line.center().y));
    assert_eq!(monitor.menu(), Some(MonitorMenu::KeepConnected));
    let kept = MonitorPrefs {
        kept_hosts: vec!["ssh:web-01".into()],
        ..MonitorPrefs::default()
    };
    assert_eq!(monitor.take(), [Seen::Prefs(kept)]);
    let rows = monitor
        .view
        .read_with(&monitor.cx, |view, cx| view.rows(cx));
    let web = rows.iter().find(|row| row.id == WEB).expect("web-01");
    assert!(web.kept);
    assert!(rows.iter().filter(|row| row.id != WEB).all(|row| !row.kept));
    // And unticks it.
    monitor.press("monitor-keep-ssh:web-01");
    assert_eq!(monitor.take(), [Seen::Prefs(MonitorPrefs::default())]);

    // Nothing by that name.
    monitor.cx.simulate_input("zzz");
    monitor.cx.run_until_parked();
    assert!(monitor.find("monitor-keep-ssh:web-01").is_none());
    assert!(monitor.find("monitor-keep-none").is_some());

    monitor.click(point(px(300.), px(700.)));
    assert_eq!(monitor.menu(), None);
    assert_eq!(monitor.take(), []);
}

#[gpui::test]
fn a_rows_menu_opens_under_its_button_and_where_the_other_button_pressed(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let more = monitor.at(&format!("monitor-more-{WEB}"));
    monitor.press(&format!("monitor-more-{WEB}"));
    assert_eq!(monitor.menu(), Some(MonitorMenu::Row(WEB.into())));
    // Under the button, from its left edge where the window has the room: beside the
    // window's edge it ends 16px before it.
    let list = monitor.at("monitor-row-menu");
    assert!(near(list.top(), more.bottom()), "{list:?} under {more:?}");
    assert!(more.left() + list.size.width > px(1420. - 16.));
    assert!(near(list.right(), px(1420. - 16.)), "{list:?}");
    for entry in ["Go to its tab", "New terminal", "Workloads", "Copy address"] {
        assert!(monitor.find(&format!("monitor-row-menu-{entry}")).is_some());
    }
    // Four entries of 32px, a rule with 5px around it after the terminals, and the
    // paper's 5px and hairline at each end.
    assert!(near(list.size.height, px(4. * 32. + 11. + 12.)), "{list:?}");
    monitor.press("monitor-row-menu-Go to its tab");
    assert_eq!(monitor.menu(), None);
    assert_eq!(monitor.take(), [Seen::Tab("tab-web".into())]);

    // The other button on a row opens the same menu where the pointer is.
    let row = monitor.at(&format!("monitor-row-{CACHE}"));
    let pointer = point(row.left() + px(400.), row.center().y);
    monitor.other_button(pointer);
    assert_eq!(monitor.menu(), Some(MonitorMenu::Row(CACHE.into())));
    let list = monitor.at("monitor-row-menu");
    assert!(near(list.left(), pointer.x) && near(list.top(), pointer.y));
    // No tab shows cache-01, so there is none to go to.
    assert!(monitor.find("monitor-row-menu-Go to its tab").is_none());
    monitor.press("monitor-row-menu-New terminal");
    assert_eq!(monitor.take(), [Seen::Session("cache-01".into())]);

    monitor.other_button(pointer);
    monitor.press("monitor-row-menu-Workloads");
    assert_eq!(monitor.take(), [Seen::Environments("ssh:cache-01".into())]);

    monitor.other_button(pointer);
    monitor.press("monitor-row-menu-Copy address");
    assert_eq!(monitor.menu(), None);
    let copied = monitor
        .cx
        .read_from_clipboard()
        .and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("deploy@cache-01.prod.internal"));
    assert_eq!(monitor.take(), []);

    // This computer has a terminal to open and nothing else.
    monitor.press("monitor-more-local");
    assert_eq!(monitor.menu(), Some(MonitorMenu::Row("local".into())));
    assert!(monitor.find("monitor-row-menu-Copy address").is_none());
    monitor.press("monitor-row-menu-New terminal");
    assert_eq!(monitor.take(), [Seen::LocalTerminal]);

    // A press beside the menu closes it.
    monitor.press(&format!("monitor-more-{WEB}"));
    monitor.click(point(px(300.), px(700.)));
    assert_eq!(monitor.menu(), None);
    assert_eq!(monitor.take(), []);
}

#[gpui::test]
fn the_sideways_scrollbar_is_dragged_and_pages_where_its_track_is_pressed(cx: &mut TestAppContext) {
    // Every column but the last, in a pane too narrow for them.
    let prefs = MonitorPrefs {
        columns: MONITOR_COLUMNS
            .into_iter()
            .filter(|column| *column != MonitorColumn::Kernel)
            .collect(),
        ..MonitorPrefs::default()
    };
    let mut monitor = monitor(cx, prefs, 900.);
    let (scrolled, max) = monitor.sideways();
    assert_eq!(scrolled, 0.);
    assert!(max > 100., "the columns are wider than the pane: {max}");

    // The scrollbar has the last 10px of the pane, from edge to edge; its thumb is the
    // share of the table that is in view.
    let track = monitor.at("monitor-sideways");
    let thumb = monitor.at("monitor-sideways-thumb");
    assert_eq!(track.size.height, px(SIDEWAYS_SCROLLBAR));
    assert!(near(track.left(), px(0.)) && near(track.right(), px(900.)));
    assert!(near(track.bottom(), px(880.)));
    let width = f32::from(track.size.width);
    let length = width * width / (width + max);
    assert!(
        (f32::from(thumb.size.width) - length).abs() < 1.,
        "{thumb:?}"
    );
    assert!(near(thumb.left(), track.left()));
    assert_eq!(thumb.size.height, px(SIDEWAYS_SCROLLBAR - 4.));

    // Dragged, the thumb stays under the pointer and the numbers move under the host and
    // the buttons, which stay.
    let cell = monitor.at(&format!("monitor-cell-memory-{WEB}"));
    let name = monitor.at(&format!("monitor-name-{WEB}"));
    let more = monitor.at(&format!("monitor-more-{WEB}"));
    let grab = thumb.center();
    let none = Modifiers::none();
    monitor
        .cx
        .simulate_mouse_down(grab, MouseButton::Left, none);
    monitor
        .cx
        .simulate_mouse_move(grab + point(px(20.), px(0.)), MouseButton::Left, none);
    // The pointer may leave the track on its way.
    monitor
        .cx
        .simulate_mouse_move(grab + point(px(60.), px(-200.)), MouseButton::Left, none);
    monitor.cx.run_until_parked();
    let dragged = 60. * max / (width - length);
    let (scrolled, _) = monitor.sideways();
    assert!((scrolled - dragged).abs() < 1., "{scrolled} for {dragged}");
    let moved = monitor.at("monitor-sideways-thumb");
    assert!(near(moved.left(), thumb.left() + px(60.)), "{moved:?}");
    let shifted = monitor.at(&format!("monitor-cell-memory-{WEB}"));
    assert!(
        near(shifted.left(), cell.left() - px(dragged)),
        "{shifted:?}"
    );
    assert_eq!(monitor.at(&format!("monitor-name-{WEB}")), name);
    assert_eq!(monitor.at(&format!("monitor-more-{WEB}")), more);
    monitor
        .cx
        .simulate_mouse_up(grab + point(px(60.), px(-200.)), MouseButton::Left, none);
    monitor.cx.run_until_parked();
    // Let go, the pointer moves nothing any more.
    monitor.point_at(grab + point(px(200.), px(0.)));
    assert_eq!(monitor.sideways().0, scrolled);

    // A press on the track pages by 87.5% of the pane toward it.
    let page = width * PAGE_FRACTION;
    monitor.click(point(track.right() - px(3.), track.center().y));
    let paged = (scrolled + page).min(max);
    assert!((monitor.sideways().0 - paged).abs() < 0.01);
    monitor.click(point(track.left() + px(1.), track.center().y));
    let back = (paged - page).max(0.);
    assert!((monitor.sideways().0 - back).abs() < 0.01);

    // All the way: the thumb ends where the track does.
    monitor.view.update(&mut monitor.cx, |view, cx| {
        view.scroll_sideways_to(f32::MAX, cx)
    });
    monitor.cx.run_until_parked();
    assert_eq!(monitor.sideways(), (max, max));
    let thumb = monitor.at("monitor-sideways-thumb");
    assert!(near(thumb.right(), track.right()), "{thumb:?}");

    // A column that is ticked in is scrolled to: the last one is at the end.
    monitor
        .view
        .update(&mut monitor.cx, |view, cx| view.scroll_sideways_to(0., cx));
    monitor.press("monitor-columns");
    monitor.press("monitor-column-kernel");
    let (scrolled, wider) = monitor.sideways();
    assert!(wider > max);
    assert_eq!(scrolled, wider);
}

#[gpui::test]
fn the_buttons_of_a_row_come_to_full_strength_under_the_pointer_in_120_ms(cx: &mut TestAppContext) {
    let prefs = MonitorPrefs {
        kept_hosts: vec!["ssh:cache-01".into()],
        ..MonitorPrefs::default()
    };
    let mut monitor = monitor(cx, prefs, 1420.);
    let strength = |monitor: &mut Monitor, row: &str| {
        monitor
            .view
            .read_with(&monitor.cx, |view, cx| view.actions_opacity(row, cx))
            .expect("the row is drawn")
    };
    let lift = 1. - ACTIONS_OPACITY;
    assert_eq!(ACTIONS_FADE_MS, 120);
    assert_eq!(strength(&mut monitor, WEB), ACTIONS_OPACITY);
    // The buttons of a kept host are at full strength wherever the pointer is.
    assert_eq!(strength(&mut monitor, CACHE), 1.);

    // The pointer comes onto the row: opacity 120ms ease.
    let row = monitor.at(&format!("monitor-row-{WEB}")).center();
    monitor.point_at(row);
    assert_eq!(strength(&mut monitor, WEB), ACTIONS_OPACITY);
    monitor.wait(30);
    assert!(about(
        strength(&mut monitor, WEB),
        ACTIONS_OPACITY + lift * ease(0.25)
    ));
    monitor.wait(30);
    assert!(about(
        strength(&mut monitor, WEB),
        ACTIONS_OPACITY + lift * ease(0.5)
    ));
    monitor.wait(60);
    assert_eq!(strength(&mut monitor, WEB), 1.);
    assert_eq!(strength(&mut monitor, "local"), ACTIONS_OPACITY);

    // It leaves: back the same way.
    monitor.point_away();
    assert_eq!(strength(&mut monitor, WEB), 1.);
    monitor.wait(60);
    assert!(about(strength(&mut monitor, WEB), 1. - lift * ease(0.5)));
    monitor.wait(60);
    assert_eq!(strength(&mut monitor, WEB), ACTIONS_OPACITY);

    // Turned back on its way, it takes as long as it had been under way, as a browser's
    // transition does.
    monitor.point_at(row);
    monitor.wait(30);
    let reached = strength(&mut monitor, WEB);
    monitor.point_away();
    assert_eq!(strength(&mut monitor, WEB), reached);
    let back = (ACTIONS_FADE_MS as f32 * ease(0.25)).ceil() as u64;
    monitor.wait(back - 5);
    assert!(strength(&mut monitor, WEB) > ACTIONS_OPACITY);
    monitor.wait(5);
    assert_eq!(strength(&mut monitor, WEB), ACTIONS_OPACITY);

    // Where motion is to be reduced, the buttons are there at once.
    monitor.cx.update(|_, cx| cx.set_reduce_motion(true));
    monitor.point_at(row);
    assert_eq!(strength(&mut monitor, WEB), 1.);
}

#[gpui::test]
fn the_buttons_of_a_row_that_has_the_keyboard_are_at_full_strength(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let strongest = |monitor: &mut Monitor| {
        monitor.view.read_with(&monitor.cx, |view, cx| {
            ["local", WEB, CACHE].map(|row| view.actions_opacity(row, cx).unwrap())
        })
    };
    assert_eq!(strongest(&mut monitor), [ACTIONS_OPACITY; 3]);
    // Tab walks the controls of the toolbar and the headings, then the rows' buttons: at
    // each step no row or one row holds the keyboard, and each row gets it in its turn.
    // From the filter on.
    let field = monitor.at("monitor-interval");
    monitor.click(point(field.left() - px(60.), field.center().y));
    let mut held = [false; 3];
    for _ in 0..60 {
        monitor.cx.simulate_keystrokes("tab");
        monitor.wait(ACTIONS_FADE_MS);
        let strengths = strongest(&mut monitor);
        let full: Vec<usize> = (0..3).filter(|row| strengths[*row] == 1.).collect();
        assert!(full.len() <= 1, "{strengths:?}");
        assert!(
            strengths
                .iter()
                .all(|strength| *strength == 1. || *strength == ACTIONS_OPACITY)
        );
        if let Some(row) = full.first() {
            held[*row] = true;
        }
    }
    assert_eq!(held, [true; 3]);
}

#[gpui::test]
fn a_meter_moves_to_a_new_reading_in_300_ms(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let fill = |monitor: &mut Monitor| {
        monitor
            .view
            .read_with(&monitor.cx, |view, cx| {
                view.meter_fill(WEB, MonitorColumn::Memory, cx)
            })
            .expect("the meter is drawn")
    };
    assert_eq!(METER_EASE_MS, 300);
    // What is drawn first is where it belongs: nothing moves.
    assert!(about(fill(&mut monitor), 0.25));
    monitor.wait(1_000);
    assert!(about(fill(&mut monitor), 0.25));

    // transform 300ms ease-out, from what is shown.
    let read = |monitor: &mut Monitor, memory: f64, seconds: f64| {
        monitor.view.update(&mut monitor.cx, |view, cx| {
            view.receive(reading(WEB, memory, seconds), cx)
        });
        monitor.cx.run_until_parked();
    };
    read(&mut monitor, 0.75, 10.);
    assert!(about(fill(&mut monitor), 0.25));
    monitor.wait(75);
    assert!(about(fill(&mut monitor), 0.25 + 0.5 * ease_out(0.25)));
    monitor.wait(75);
    assert!(about(fill(&mut monitor), 0.25 + 0.5 * ease_out(0.5)));
    // Another reading on its way: on from what is shown, for 300ms again.
    let shown = fill(&mut monitor);
    read(&mut monitor, 0.5, 15.);
    assert!(about(fill(&mut monitor), shown));
    monitor.wait(150);
    assert!(about(
        fill(&mut monitor),
        shown + (0.5 - shown) * ease_out(0.5)
    ));
    monitor.wait(150);
    assert!(about(fill(&mut monitor), 0.5));
    // The other meters of the row and the other rows stayed where they were.
    let others = monitor.view.read_with(&monitor.cx, |view, cx| {
        [
            view.meter_fill(WEB, MonitorColumn::Disk, cx),
            view.meter_fill(CACHE, MonitorColumn::Memory, cx),
        ]
    });
    assert!(about(others[0].unwrap(), 0.4) && about(others[1].unwrap(), 0.25));

    // Where motion is to be reduced, a meter is at its value at once.
    monitor.cx.update(|_, cx| cx.set_reduce_motion(true));
    read(&mut monitor, 0.9, 20.);
    assert!(about(fill(&mut monitor), 0.9));
}

#[gpui::test]
fn the_meters_of_the_statistics_pane_move_to_a_new_reading_in_300_ms(cx: &mut TestAppContext) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let backend = sandbox.backend.clone();
    let window = cx.add_window(move |_, _| HostStatsPane::new(backend));
    let pane = window.root(cx).expect("the pane is the window's root");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let cx = &mut cx;
    let source = HostStatsSource::Ssh("conn-web-01".into());
    let mut readings = HostStatsReadings::default();
    let mut read = |cx: &mut VisualTestContext, memory: f64, seconds: f64| {
        let answer = HostStatsResponse::Ok {
            sampled_at: (seconds * 1000.) as i64,
            sample: sample(memory, seconds),
        };
        readings.store(Ok(answer), true);
        let (source, readings) = (source.clone(), readings.clone());
        pane.update(cx, |pane, cx| pane.show(source, readings, cx));
        cx.run_until_parked();
    };
    let fill = |cx: &mut VisualTestContext, reading: &str| {
        pane.read_with(cx, |pane, cx| pane.meter_fill(reading, cx))
    };
    let wait = |cx: &mut VisualTestContext, ms: u64| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    assert_eq!(fill(cx, "Memory"), None);

    // The first reading is drawn where it belongs.
    read(cx, 0.25, 0.);
    assert!(about(fill(cx, "Memory").unwrap(), 0.25));
    assert!(about(fill(cx, "Disk").unwrap(), 0.4));
    // The next one is moved to.
    read(cx, 0.75, 3.);
    assert!(about(fill(cx, "Memory").unwrap(), 0.25));
    wait(cx, 150);
    assert!(about(
        fill(cx, "Memory").unwrap(),
        0.25 + 0.5 * ease_out(0.5)
    ));
    assert!(about(fill(cx, "Disk").unwrap(), 0.4));
    wait(cx, 150);
    assert!(about(fill(cx, "Memory").unwrap(), 0.75));
    // CPU has a value from the second reading on, and moves there from nothing.
    assert!(about(fill(cx, "CPU").unwrap(), 0.25));
    drop(sandbox);
}

#[gpui::test]
fn tooltips_wait_as_long_as_upstreams_and_the_next_one_comes_at_once(cx: &mut TestAppContext) {
    let mut monitor = monitor(cx, MonitorPrefs::default(), 1420.);
    let heading = monitor.at("monitor-sort-memory").center();
    let cell = monitor.at(&format!("monitor-cell-memory-{WEB}")).center();
    let name = monitor.at(&format!("monitor-name-{WEB}")).center();
    let more = monitor.at(&format!("monitor-more-{CACHE}")).center();
    assert!(!monitor.tooltips());

    // A heading's hint: 600ms.
    monitor.point_at(heading);
    monitor.wait(599);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    // On to a cell while it is open: its tooltip is there at once (enterNextDelay).
    monitor.point_at(cell);
    monitor.wait(0);
    assert!(monitor.tooltips());
    // Away, and back within 800ms: at once still.
    monitor.point_away();
    assert!(!monitor.tooltips());
    monitor.wait(799);
    monitor.point_at(name);
    monitor.wait(0);
    assert!(monitor.tooltips());
    monitor.point_away();
    assert!(!monitor.tooltips());

    // After 800ms without one, each waits its own time again: a cell 400ms,
    monitor.wait(800);
    monitor.point_at(cell);
    monitor.wait(399);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    monitor.point_away();
    // where a host's name leads 600ms,
    monitor.wait(800);
    monitor.point_at(name);
    monitor.wait(599);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    monitor.point_away();
    // and a row's button MUI's own 100ms.
    monitor.wait(800);
    monitor.point_at(more);
    monitor.wait(99);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    monitor.point_away();
    assert!(!monitor.tooltips());

    // An address that is shown whole has nothing to spell out.
    monitor.wait(800);
    let address = monitor.at(&format!("monitor-address-{WEB}")).center();
    monitor.point_at(address);
    monitor.wait(2_000);
    assert!(!monitor.tooltips());
}

#[gpui::test]
fn a_cut_address_is_spelled_out_after_300_ms_or_150_ms_after_another_tooltip(
    cx: &mut TestAppContext,
) {
    // Too narrow for the columns: the host has its least width, and its address is cut.
    let mut monitor = monitor(cx, MonitorPrefs::default(), 900.);
    let address = monitor.at(&format!("monitor-address-{WEB}")).center();
    let heading = monitor.at("monitor-sort-latency").center();

    // TruncationTooltip: enterDelay 300,
    monitor.point_at(address);
    monitor.wait(299);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    monitor.point_away();
    assert!(!monitor.tooltips());

    // and enterNextDelay 150 while another tooltip is open or just closed.
    monitor.wait(800);
    monitor.point_at(heading);
    monitor.wait(600);
    assert!(monitor.tooltips());
    monitor.point_at(address);
    assert!(!monitor.tooltips());
    monitor.wait(149);
    assert!(!monitor.tooltips());
    monitor.wait(1);
    assert!(monitor.tooltips());
    monitor.point_away();
    assert!(!monitor.tooltips());
}
