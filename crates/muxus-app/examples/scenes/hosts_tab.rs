//! The hosts tab on the documentation's demo sandbox, in the state of the `hosts-tab`
//! screenshot (`hack/capture.mjs`): every demo host as a card under its folder, and
//! nothing running. The tab stands where the window's pane shows it in that picture, so
//! the same crop compares both.
//!
//! ```bash
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png \
//!   -- target/debug/examples/scenes hosts_tab
//! ```
//!
//! - `MUXUS_THEME=light|dark` (default light)
//! - `MUXUS_HOSTS_TAB_SCENE`: `cards` (default), `table`, `running` (tabs open to
//!   web-01, db-01 and this computer, listed beneath their cards), `table-running` (the
//!   same as a table, sorted by name), `empty` (no saved host), `kept` (hosts whose Rex
//!   keeps sessions: build-01 read as it is, others as they were last seen, one starting,
//!   one whose server does not run, and two that are no saved host) and `table-kept`
//!   (the same as a table)
//! - `MUXUS_WINDOW=fullscreen` fills the monitor
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use std::collections::{BTreeMap, HashMap};

use muxus_app::features::environments::model::{
    EnvironmentCount, EnvironmentHost, environment_badges, environment_host_for_managed,
};
use muxus_app::features::hosts_tab::{HostsTab, HostsTabEvent, HostsTabFeed, HostsTabInput};
use muxus_app::features::launcher::demo::{demo_env, run_demo};
use muxus_app::features::rex::demo::{DEMO_REX_FOLDER, DEMO_REX_HOST, demo_rex_environment};
use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
use muxus_app::features::rex::sessions::typed_rex_host;
use muxus_app::features::tmux::records::ListedHost;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::group_managed_hosts;
use muxus_app::hosts::kept_hosts::{KeptHosts, listed_host_for_managed};
use muxus_app::hosts::sidebar_sessions::SidebarTab;
use muxus_app::hosts::sidebar_sessions::{
    KeptHostsInput, KeptLink, KeptLinkReason, KeptLinkState, KeptListing, list_kept_hosts,
};
use muxus_app::hosts::table::{HostsTableColumn, HostsTableSort};
use muxus_app::model::Catalog;
use muxus_app::model::demo::{demo_catalog, demo_folder_styles};
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::sidebar::live_counts::LiveCounts;
use muxus_app::state::tab_state::TabStatus;
use muxus_core::environments::HostEnvironment;
use muxus_core::rex::RexEnvironment;
use muxus_store::prefs::state::HostsTabView;
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    div, px,
};
use serde_json::json;

/// Where the pane shows the tab in the 1420x880 window of the screenshot.
const PANE: (f32, f32, f32, f32) = (334., 97., 1079., 750.);

/// The tab in the place of the window's pane. It does what a window would do with the
/// layout the tab asks for, so the two layouts and the columns can be tried.
struct Scene {
    tab: Entity<HostsTab>,
    view: HostsTabView,
    sort: HostsTableSort,
    _subscription: Subscription,
}

impl Scene {
    fn on_event(&mut self, tab: Entity<HostsTab>, event: &HostsTabEvent, cx: &mut Context<Self>) {
        match event {
            HostsTabEvent::SetView(view) => self.view = *view,
            HostsTabEvent::SetSort(sort) => self.sort = *sort,
            _ => return,
        }
        let (view, sort) = (self.view, self.sort);
        tab.update(cx, |tab, cx| tab.set_layout(view, sort, cx));
    }
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (left, top, width, height) = PANE;
        div().size_full().child(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .child(self.tab.clone()),
        )
    }
}

/// `DEMO_ICONS` of `hack/demo-hosts.mjs`: the icons the demo's hosts were given, by alias
/// or by name.
const DEMO_ICONS: &[(&str, &str)] = &[
    ("web-01", "debian"),
    ("web-02", "debian"),
    ("cache-01", "ubuntu"),
    ("bastion", "bastion"),
    ("db-01", "database"),
    ("db-primary", "database"),
    ("build-01", "ubuntu"),
    ("core-switch (console)", "switch"),
    ("win-build", "windows"),
];

/// The demo's hosts with the icons the screenshot shows them with.
fn with_demo_icons(mut catalog: Catalog) -> Catalog {
    let icon_of = |name: &str| {
        DEMO_ICONS
            .iter()
            .find(|(host, _)| *host == name)
            .map(|(_, icon)| icon.to_string())
    };
    for host in &mut catalog.ssh.hosts {
        if let (Some(icon), Some(metadata)) = (icon_of(&host.alias), host.metadata.as_mut()) {
            metadata.icon = Some(icon);
        }
    }
    for host in &mut catalog.profiles {
        if let Some(icon) = icon_of(&host.name) {
            host.metadata.icon = Some(icon);
        }
    }
    catalog
}

/// The key of the demo host called `name`.
fn host_key(catalog: &Catalog, name: &str) -> String {
    let ssh = &catalog.ssh;
    group_managed_hosts(
        &ssh.hosts,
        &catalog.profiles,
        &ssh.files,
        Some(&ssh.path),
        "",
    )
    .into_iter()
    .flat_map(|group| group.hosts)
    .find(|host| host.display_name() == name)
    .map(|host| host.key())
    .unwrap_or_else(|| panic!("the demo lists no host called {name}"))
}

fn tab(id: &str, host_key: &str, title: &str, cwd: &str) -> SidebarTab {
    SidebarTab {
        id: id.into(),
        host_key: host_key.into(),
        title: title.into(),
        status: TabStatus::Connected,
        cwd: Some(cwd.into()),
        failure: None,
        kept: None,
    }
}

/// The demo host called `name`.
fn host_called(catalog: &Catalog, name: &str) -> ManagedHost {
    let ssh = &catalog.ssh;
    group_managed_hosts(
        &ssh.hosts,
        &catalog.profiles,
        &ssh.files,
        Some(&ssh.path),
        "",
    )
    .into_iter()
    .flat_map(|group| group.hosts)
    .find(|host| host.display_name() == name)
    .unwrap_or_else(|| panic!("the demo lists no host called {name}"))
}

/// A Rex server that keeps one session of one terminal.
fn one_session(label: &str, title: &str, cwd: &str) -> RexEnvironment {
    serde_json::from_value(json!({
        "version": "1.0.2",
        "running": true,
        "sessions": [{
            "id": format!("session:{label}"),
            "label": label,
            "windows": [{
                "id": format!("window:{label}"),
                "label": "Window 1",
                "terminals": [{
                    "id": format!("block:{label}"),
                    "label": "shell",
                    "title": title,
                    "cwd": cwd,
                }],
                "layout": { "terminal": format!("block:{label}") },
            }],
        }],
    }))
    .expect("a Rex server")
}

/// What the `kept` scenes list: the hosts whose Rex keeps sessions with how current each
/// is here, and the mark of what the build host runs.
fn kept_hosts(catalog: &Catalog) -> (Vec<KeptListing>, HashMap<String, Vec<EnvironmentCount>>) {
    const MINUTE: i64 = 60_000;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64);
    let saved = |name: &str| {
        environment_host_for_managed(&host_called(catalog, name)).expect("a host with a shell")
    };
    let typed = |target: &str| typed_rex_host(target).expect("a destination");
    let offline = |reason: Option<KeptLinkReason>, problem: Option<&str>| KeptLink {
        state: KeptLinkState::Offline,
        reason,
        problem: problem.map(str::to_owned),
    };
    let build = demo_rex_environment();
    let stopped = RexEnvironment {
        running: false,
        ..RexEnvironment::default()
    };
    // Each host, what its Rex keeps, how long ago that was read, and how current it is.
    let found: Vec<(EnvironmentHost, RexEnvironment, i64, KeptLink)> = vec![
        (
            saved(DEMO_REX_HOST),
            build.clone(),
            0,
            KeptLink::of(KeptLinkState::Live),
        ),
        (
            saved("cache-01"),
            one_session("warm-up", "redis-cli --pipe", "/srv/cache"),
            5 * MINUTE,
            offline(
                Some(KeptLinkReason::Unreachable),
                Some("connect ETIMEDOUT 10.20.0.31:22"),
            ),
        ),
        (
            saved("db-01"),
            one_session("migrate", "psql edge", "/var/lib/postgresql"),
            125 * MINUTE,
            offline(Some(KeptLinkReason::Login), None),
        ),
        (
            saved("web-02"),
            one_session("deploy", "tail -f deploy.log", "/srv/edge"),
            MINUTE,
            offline(None, None),
        ),
        (
            saved("web-01"),
            one_session("access", "tail -f access.log", "/var/log/nginx"),
            2 * MINUTE,
            KeptLink::of(KeptLinkState::Connecting),
        ),
        (
            saved("bastion"),
            stopped,
            0,
            KeptLink::of(KeptLinkState::Live),
        ),
        (
            typed("ops@staging-7"),
            one_session("rollout", "deploy.sh staging", "~/src/edge"),
            0,
            KeptLink::of(KeptLinkState::Live),
        ),
        (
            typed("root@10.20.0.44"),
            one_session("rescue", "fsck /dev/sdb1", "/root"),
            40 * MINUTE,
            offline(Some(KeptLinkReason::Unreachable), None),
        ),
    ];
    let mut hosts = RexHosts::default();
    let mut links = HashMap::new();
    for (host, rex, ago, link) in found {
        let read = KeptFound {
            rex: Found::Read(rex),
            tmux: Found::Absent,
        };
        hosts.remember(&host, &read, now - ago);
        links.insert(host.key.clone(), link);
    }
    // As the window lists them: from what the hub stores, beside the hosts of the list.
    let mut kept = KeptHosts::from_item(Some(&hosts.stored()));
    kept.links = links;
    let ssh = &catalog.ssh;
    let listed: HashMap<String, ListedHost> = group_managed_hosts(
        &ssh.hosts,
        &catalog.profiles,
        &ssh.files,
        Some(&ssh.path),
        "",
    )
    .into_iter()
    .flat_map(|group| group.hosts)
    .filter_map(|host| listed_host_for_managed(&host))
    .map(|host| (host.key.clone(), host))
    .collect();
    let listings = list_kept_hosts(KeptHostsInput {
        order: &kept.order,
        records: &kept.hosts,
        links: &kept.links,
        hosts: &listed,
        local: &ListedHost::local(),
        config_ready: true,
        saved_ready: true,
    });
    let marks = HashMap::from([(
        host_key(catalog, DEMO_REX_HOST),
        environment_badges(&[HostEnvironment::Rex(build)]),
    )]);
    (listings, marks)
}

pub fn main() {
    let scene = std::env::var("MUXUS_HOSTS_TAB_SCENE").unwrap_or_else(|_| "cards".into());
    let env = demo_env("hosts-tab", |_| {});
    run_demo(&env, move |window, cx| {
        let catalog = if scene == "empty" {
            Catalog::default()
        } else {
            with_demo_icons(demo_catalog())
        };
        let table = scene.starts_with("table");
        let running = scene.ends_with("running");
        let view = if table {
            HostsTabView::Table
        } else {
            HostsTabView::Cards
        };
        let sort = HostsTableSort {
            column: (scene == "table-running").then_some(HostsTableColumn::Name),
            descending: false,
        };
        let kept = scene.ends_with("kept").then(|| {
            let (listings, marks) = kept_hosts(&catalog);
            let build = host_key(&catalog, DEMO_REX_HOST);
            let feed = HostsTabFeed {
                tabs: vec![tab("tab-1", &build, DEMO_REX_HOST, DEMO_REX_FOLDER)],
                active_id: Some("tab-1".into()),
                listings,
                ..HostsTabFeed::default()
            };
            let live = BTreeMap::from([(
                build,
                LiveCounts {
                    connected: 1,
                    connecting: 0,
                },
            )]);
            (feed, live, marks)
        });
        let feed = running.then(|| {
            let web = host_key(&catalog, "web-01");
            let db = host_key(&catalog, "db-01");
            let tabs = vec![
                tab("tab-1", &web, "web-01", "/srv/edge"),
                tab("tab-2", &web, "web-01 (2)", "/var/log/nginx"),
                tab("tab-3", &db, "db-01", "/var/lib/postgresql"),
                tab("tab-4", "local", "Local terminal", "~/projects"),
            ];
            let live: BTreeMap<String, LiveCounts> = [(web, 2), (db, 1)]
                .into_iter()
                .map(|(key, connected)| {
                    (
                        key,
                        LiveCounts {
                            connected,
                            connecting: 0,
                        },
                    )
                })
                .collect();
            (
                HostsTabFeed {
                    tabs,
                    active_id: Some("tab-3".into()),
                    ..HostsTabFeed::default()
                },
                live,
            )
        });
        let input = HostsTabInput {
            catalog,
            folders: FolderPrefs::with_styles(demo_folder_styles()),
            view,
            sort,
            ..HostsTabInput::default()
        };
        cx.new(|cx| {
            let tab = cx.new(|cx| {
                let mut tab = HostsTab::new(input, window, cx);
                if let Some((feed, live)) = feed {
                    tab.set_feed(feed, cx);
                    tab.set_live(live, cx);
                }
                if let Some((feed, live, marks)) = kept {
                    tab.set_feed(feed, cx);
                    tab.set_live(live, cx);
                    tab.set_environment_marks(marks, None, cx);
                }
                tab
            });
            Scene {
                _subscription: cx.subscribe(&tab, Scene::on_event),
                tab,
                view,
                sort,
            }
        })
        .into()
    });
}
