//! What the window tells the Hosts panel of what runs where, and what it does for the rows
//! beneath a host and for the bar above them (`useSidebarSessions`,
//! `session-row-actions.ts`, the handlers of `SessionSidebar.tsx`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use muxus_app::features::settings::section::{SettingsSection, SettingsTarget};
use muxus_app::features::tmux::records::ListedHost;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::drop::open_dragged_hosts;
use muxus_app::hosts::kept_hosts::{KeptHosts, listed_host_for_managed};
use muxus_app::hosts::session_row_actions::{
    SessionRowOpening, close_session_row, open_session_row,
};
use muxus_app::hosts::sidebar_sessions::{
    KeptHostsInput, KeptLink, KeptListing, list_kept_hosts, sidebar_tabs,
};
use muxus_app::model::SessionProfile;
use muxus_app::sidebar::kind_icon::{environment_tab_icon, host_kind_icon_name};
use muxus_app::sidebar::open_host::{HostOpening, OpenGesture, open_host, typed_host};
use muxus_app::sidebar::tree_dnd::DragSource;
use muxus_app::state::pane_actions::shows_kept_terminal;
use muxus_app::state::session_actions::{OpenOptions, connect_managed_host_as};
use muxus_app::state::tab_canvas::tabs_in_order;
use muxus_app::state::tab_focus::go_to_tab;
use muxus_app::state::tab_state::TerminalTab;
use muxus_app::state::tab_strip::tool_icon;
use muxus_ui::gpui_kit::{App, Context, EntityId, Global, Pixels, Point, Window};

use crate::ui::shell::{AppShell, ShellMenu};
use crate::ui::sidebar::{SidebarAction, SidebarFeed, UnlistedKept};

/// The hosts on which something keeps sessions running, and their sessions as they were
/// last read (`useRexHostsStore`), as each window lists them: the hosts are the same in
/// every window, as the client state they are kept in is, and how current each is is the
/// window's own. The window's Rex hub reads the servers and keeps the client state; what it
/// holds is put here after every change ([`AppShell::set_kept_hosts`]), and the Hosts panel
/// lists what is in it.
#[derive(Default)]
struct KeptHostsStore(HashMap<EntityId, KeptHosts>);

impl Global for KeptHostsStore {}

/// What a tab shows where that is not a terminal (`paneIcon`): a tool by the tool, a remote
/// desktop, a device or a page by its kind, and a container, a pod or a VM by what was
/// entered. A terminal of a session a server keeps is a terminal like any other.
fn shown_icon(tab: &TerminalTab) -> Option<&'static str> {
    let profile = tab.profile.as_ref()?;
    if let Some(tool) = tab.tool {
        return Some(tool_icon(tool));
    }
    if !matches!(profile, SessionProfile::Local(_) | SessionProfile::Ssh(_)) {
        return Some(host_kind_icon_name(profile.kind()));
    }
    if shows_kept_terminal(tab) {
        return None;
    }
    environment_tab_icon(profile)
}

pub(crate) fn kept_hosts(cx: &mut App, window: EntityId) -> &mut KeptHosts {
    cx.default_global::<KeptHostsStore>()
        .0
        .entry(window)
        .or_default()
}

impl AppShell {
    /// The hosts whose kept sessions the panel lists (`listRexHosts`), and the rows whose
    /// sessions are folded away.
    pub(crate) fn kept_listings(
        &self,
        cx: &mut Context<Self>,
    ) -> (Vec<KeptListing>, BTreeSet<String>) {
        let window = cx.entity_id();
        let kept = kept_hosts(cx, window);
        let folded: BTreeSet<String> = kept.collapsed.iter().cloned().collect();
        // Nothing was found anywhere: no host has to be looked up for it.
        if kept.order.is_empty() {
            return (Vec::new(), folded);
        }
        let hosts: HashMap<String, ListedHost> = self
            .sidebar
            .read(cx)
            .all_hosts()
            .iter()
            .filter_map(listed_host_for_managed)
            .map(|host| (host.key.clone(), host))
            .collect();
        // A host missing from the sidebar's hosts is gone once those were read, and not while
        // a window that has just opened still waits for them (`configReady`, `savedReady`).
        let read = self.panels.catalog_loaded;
        let kept = kept_hosts(cx, window);
        let listings = list_kept_hosts(KeptHostsInput {
            order: &kept.order,
            records: &kept.hosts,
            links: &kept.links,
            hosts: &hosts,
            local: &ListedHost::local(),
            config_ready: read,
            saved_ready: read,
        });
        (listings, folded)
    }

    /// What is known of the hosts whose kept sessions the panel does not list: those taken
    /// out of the sidebar by hand, and those that keep nothing yet. Their menus put the
    /// sessions back, or start a first one.
    fn unlisted_kept(
        &self,
        listings: &[KeptListing],
        cx: &mut Context<Self>,
    ) -> BTreeMap<String, UnlistedKept> {
        let window = cx.entity_id();
        let kept = kept_hosts(cx, window);
        if kept.hosts.len() == listings.len() {
            return BTreeMap::new();
        }
        kept.hosts
            .iter()
            .filter(|(key, _)| !listings.iter().any(|listing| listing.host.key == **key))
            .map(|(key, record)| {
                let unlisted = UnlistedKept {
                    record: record.clone(),
                    link: kept.links.get(key).cloned(),
                };
                (key.clone(), unlisted)
            })
            .collect()
    }

    /// What the window's Rex hub holds of the hosts that keep sessions, after every change
    /// of it: the item it keeps in the client state, and how current each host is here.
    pub(crate) fn set_kept_hosts(
        &mut self,
        item: &str,
        links: HashMap<String, KeptLink>,
        cx: &mut Context<Self>,
    ) {
        let window = cx.entity_id();
        let kept = kept_hosts(cx, window);
        let mut changed = kept.take_item(Some(item));
        if kept.links != links {
            kept.links = links;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Before each frame: what runs where, for the rows beneath the hosts. The panel
    /// compares it with what it had and draws again only for a change it shows.
    pub(crate) fn feed_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = sidebar_tabs(tabs_in_order(&self.tabs.root, &self.tabs.tabs));
        // What programs report is only said where the setting shows it.
        let reports: HashMap<_, _> = if self.prefs.show_program_status {
            tabs.iter()
                .filter_map(|tab| {
                    let report = self.program_status.tab(&tab.id)?;
                    Some((tab.id.clone(), report.clone()))
                })
                .collect()
        } else {
            HashMap::new()
        };
        let icons = self
            .tabs
            .tabs
            .iter()
            .filter_map(|tab| Some((tab.id.clone(), shown_icon(tab)?)))
            .collect();
        let (listings, folded) = self.kept_listings(cx);
        // The hosts listed are kept current while they are on screen.
        self.watch_rex_hosts(
            listings
                .iter()
                .map(|listing| listing.host.key.clone())
                .collect(),
            cx,
        );
        let unlisted = self.unlisted_kept(&listings, cx);
        let feed = SidebarFeed {
            tabs,
            active_id: self.tabs.active_id.clone(),
            reports,
            icons,
            listings,
            folded,
            unlisted,
        };
        // The hosts tabs list the same hosts and what runs on them.
        self.sync_hosts_tabs(&feed, window, cx);
        if self.sidebar.read(cx).feed != feed {
            self.sidebar
                .update(cx, |sidebar, cx| sidebar.set_feed(feed, cx));
        }
    }

    /// A click or Enter on a host of the panel (`openHost`): one with a single session in
    /// this window goes to its tab, one with several lists them beside its row, and one
    /// with none connects. Middle-click, Shift+Enter and the + always start another
    /// session.
    pub(crate) fn open_sidebar_host(
        &mut self,
        host: &ManagedHost,
        new_session: bool,
        repeat: bool,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let gesture = OpenGesture {
            new_session,
            repeat,
            ..OpenGesture::default()
        };
        self.open_host_as(host, gesture, anchor, window, cx);
    }

    /// `openHost` for a gesture, wherever the host is listed. Says whether that opened
    /// something: listing a host's sessions only asks which.
    pub(crate) fn open_host_as(
        &mut self,
        host: &ManagedHost,
        gesture: OpenGesture,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match open_host(self.tabs.tabs.iter(), &host.key(), gesture) {
            HostOpening::GoToTab(tab) => {
                go_to_tab(&mut self.tabs, &tab);
                true
            }
            HostOpening::ListSessions => {
                self.menu = Some(ShellMenu::HostSessions {
                    host: Box::new(host.clone()),
                    position: anchor.unwrap_or_else(|| window.mouse_position()),
                });
                cx.notify();
                false
            }
            HostOpening::Connect { plain } => {
                if plain {
                    self.connect_host_plain(host, cx);
                } else {
                    self.connect_host(host, None, cx);
                }
                true
            }
            HostOpening::Nothing => false,
        }
    }

    /// Hosts dragged out of the panel and dropped on a tab strip (`useTabDrop.ts`,
    /// `openDraggedHosts`): each opens in the strip's pane, and dropped on a tab the first
    /// is shown beside that tab and each of the others beside the one before it.
    pub(crate) fn drop_sidebar_hosts(
        &mut self,
        pane_id: &str,
        beside: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let mut drag = self.sidebar.update(cx, |sidebar, cx| sidebar.take_drag(cx));
        let Some(DragSource::Host { hosts: dragged }) = &drag.source else {
            return;
        };
        let all = self.listed_hosts(cx);
        let dragged: Vec<ManagedHost> = dragged
            .iter()
            .filter_map(|dragged| all.iter().find(|host| host.key() == dragged.host_key))
            .cloned()
            .collect();
        // Without page views in this build a page opens in a browser: it has no tab to
        // place.
        let hosts = self.open_web_hosts_of(&dragged, cx);
        let new = self.new_terminals(false, cx);
        let guard = &mut self.launch_guard;
        let now = Instant::now();
        open_dragged_hosts(
            &mut self.tabs,
            &mut drag,
            pane_id,
            &hosts,
            beside,
            // What is dropped on a pane belongs there, a page set to open in the browser too.
            |tabs, host| {
                connect_managed_host_as(
                    tabs,
                    guard,
                    host,
                    None,
                    OpenOptions::in_tab(),
                    now,
                    &|profile, saved| new.profile(profile, saved),
                )
            },
        );
        self.tabs_changed(cx);
    }

    /// What the bar above the hosts and the rows beneath them ask of the window.
    pub(crate) fn on_hosts_panel_action(
        &mut self,
        action: SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SidebarAction::SetHostView(view) => {
                self.prefs.sidebar_host_view = view;
                self.prefs_changed(cx);
            }
            SidebarAction::SetHostGrouping(grouping) => {
                self.prefs.sidebar_host_grouping = grouping;
                self.prefs_changed(cx);
            }
            SidebarAction::OpenHostsTab => {
                self.tabs.open_hosts();
            }
            SidebarAction::OpenSession(node) => match open_session_row(&node) {
                SessionRowOpening::GoToTab(tab) => go_to_tab(&mut self.tabs, tab),
                // A session a server keeps, or one terminal of it: the window's Rex hub
                // attaches to it, or brings the tabs that show it to the front.
                SessionRowOpening::KeptSession { host, session } => {
                    self.open_kept_session(&host.key, session, None, cx);
                }
                SessionRowOpening::KeptTerminal {
                    host,
                    session,
                    terminal,
                } => {
                    self.open_kept_session(&host.key, session, Some(terminal), cx);
                }
            },
            SidebarAction::CloseSession(node) => {
                self.request_close_tabs(close_session_row(&node), window, cx);
            }
            SidebarAction::CloseTabs(ids) => self.request_close_tabs(ids, window, cx),
            // Both are kept with the records of the hosts that keep sessions, which the
            // window's Rex hub writes; what it holds then comes back to every window.
            SidebarAction::MoveSession { node, up } => {
                let placement = self.sidebar.read(cx).session_placement(&node, up);
                if let Some(placement) = placement {
                    self.place_kept_session(
                        &placement.host_key,
                        &placement.session,
                        &placement.target,
                        placement.edge,
                        cx,
                    );
                }
            }
            SidebarAction::FoldSessions { key, folded } => {
                self.fold_kept_sessions(&key, folded, cx)
            }
            SidebarAction::ImportHosts => self.open_settings(
                Some(SettingsTarget {
                    section: SettingsSection::Data,
                    item: Some("Import from other clients".into()),
                }),
                cx,
            ),
            SidebarAction::OpenTypedHost {
                target,
                new_session,
            } => {
                let host = typed_host(target.clone());
                let gesture = OpenGesture {
                    new_session,
                    ..OpenGesture::default()
                };
                match open_host(self.tabs.tabs.iter(), &host.key(), gesture) {
                    HostOpening::GoToTab(tab) => go_to_tab(&mut self.tabs, &tab),
                    HostOpening::Connect { plain } => {
                        self.connect_to_target_as(&target, &target, None, plain, cx);
                    }
                    // Its tabs are listed beneath its row: there is no second list to open.
                    HostOpening::ListSessions | HostOpening::Nothing => {}
                }
            }
            _ => {}
        }
    }
}
