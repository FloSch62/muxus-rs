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
//!   same as a table, sorted by name), `empty` (no saved host)
//! - `MUXUS_WINDOW=fullscreen` fills the monitor
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use std::collections::BTreeMap;

use muxus_app::features::hosts_tab::{HostsTab, HostsTabEvent, HostsTabFeed, HostsTabInput};
use muxus_app::features::launcher::demo::{demo_env, run_demo};
use muxus_app::hosts::group_managed_hosts;
use muxus_app::hosts::sidebar_sessions::SidebarTab;
use muxus_app::hosts::table::{HostsTableColumn, HostsTableSort};
use muxus_app::model::Catalog;
use muxus_app::model::demo::{demo_catalog, demo_folder_styles};
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::sidebar::live_counts::LiveCounts;
use muxus_app::state::tab_state::TabStatus;
use muxus_store::prefs::state::HostsTabView;
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    div, px,
};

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
