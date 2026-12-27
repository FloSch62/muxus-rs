//! The hosts tab in the window (`HostsView.tsx` in a tab of the canvas): each hosts tab
//! gets its view, which is told what the Hosts panel is told, and what the view asks for
//! the window does as it does for the panel.

use std::collections::HashMap;

use muxus_app::features::host_editor::view::NewHost;
use muxus_app::features::hosts_tab::{
    DraggedHosts, DraggedSession, HostsTab, HostsTabEvent, HostsTabFeed, HostsTabInput, UnsavedAsk,
};
use muxus_app::features::rex::host_mark::HostMarkAsk;
use muxus_app::hosts::sidebar_sessions::SessionNode;
use muxus_app::sidebar::host_drag::HostDragState;
use muxus_app::state::workspace_layout::ViewKind;
use muxus_ui::gpui_kit::prelude::*;
use muxus_ui::gpui_kit::{AnyElement, Context, DragMoveEvent, Entity, Subscription, Window, div};

use crate::ui::environments::EnvironmentsRequest;
use crate::ui::shell::AppShell;
use crate::ui::sidebar::{SidebarAction, SidebarFeed};
use crate::ui::sidebar_dnd::{DraggedTreeRow, HostDrop};
use crate::ui::sidebar_menus::{KeptAsk, NewOn, SidebarMenu};

/// The view of one hosts tab.
struct KeptTab {
    view: Entity<HostsTab>,
    /// The catalog of the panel it was last given.
    catalog_rev: u64,
    _subscription: Subscription,
}

/// The views of the window's hosts tabs, by tab.
#[derive(Default)]
pub struct HostsTabs {
    views: HashMap<String, KeptTab>,
}

impl AppShell {
    /// Start the view of a new hosts tab, drop the ones whose tab closed, and tell the others
    /// what changed: the hosts and their folders, what runs where, and the preferences.
    pub(crate) fn sync_hosts_tabs(
        &mut self,
        feed: &SidebarFeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted: Vec<String> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| tab.view == Some(ViewKind::Hosts))
            .map(|tab| tab.id.clone())
            .collect();
        self.hosts_tabs.views.retain(|id, _| wanted.contains(id));
        if wanted.is_empty() {
            return;
        }
        let sidebar = self.sidebar.read(cx);
        let rev = sidebar.catalog_rev;
        let (folders, live, marks, writing) = sidebar.shared_state();
        let (wsl, wsl_icons) = (sidebar.wsl_listing().clone(), sidebar.wsl_icons().clone());
        let feed = HostsTabFeed {
            tabs: feed.tabs.clone(),
            active_id: feed.active_id.clone(),
            reports: feed.reports.clone(),
            icons: feed.icons.clone(),
            listings: feed.listings.clone(),
            folded: feed.folded.clone(),
            unlisted: feed.unlisted.clone(),
        };
        for id in wanted {
            if !self.hosts_tabs.views.contains_key(&id) {
                let input = HostsTabInput {
                    catalog: self.catalog.clone(),
                    folders: folders.clone(),
                    view: self.prefs.hosts_tab_view,
                    sort: self.prefs.hosts_tab_sort,
                    open_gesture: self.prefs.sidebar_open_gesture,
                    new_terminals: self.prefs.new_terminals,
                };
                let view = cx.new(|cx| HostsTab::new(input, window, cx));
                let subscription = cx.subscribe_in(&view, window, Self::on_hosts_tab_event);
                self.hosts_tabs.views.insert(
                    id.clone(),
                    KeptTab {
                        view,
                        catalog_rev: rev,
                        _subscription: subscription,
                    },
                );
            }
            let Some(kept) = self.hosts_tabs.views.get_mut(&id) else {
                continue;
            };
            let catalog = (kept.catalog_rev != rev).then(|| self.catalog.clone());
            kept.catalog_rev = rev;
            let in_front = self.tabs.active_id.as_deref() == Some(id.as_str());
            let (view, sort) = (self.prefs.hosts_tab_view, self.prefs.hosts_tab_sort);
            let (gesture, new_terminals) =
                (self.prefs.sidebar_open_gesture, self.prefs.new_terminals);
            kept.view.update(cx, |tab, cx| {
                if let Some(catalog) = catalog {
                    tab.set_catalog(catalog, cx);
                }
                tab.set_wsl(&wsl, &wsl_icons, cx);
                tab.set_folders(folders.clone(), cx);
                tab.set_feed(feed.clone(), cx);
                tab.set_live(live.clone(), cx);
                tab.set_layout(view, sort, cx);
                tab.set_open_gesture(gesture, cx);
                tab.set_new_terminals(new_terminals, cx);
                tab.set_environment_marks(marks.marks.clone(), marks.open.clone(), cx);
                tab.set_writing(writing, cx);
                // The catalog the window holds is the one the backend last listed.
                tab.set_ready(true, true, cx);
                if in_front {
                    tab.set_visible(true, cx);
                }
            });
        }
    }

    /// What a hosts tab shows: its view, and over it the menu a host, a folder or a row of
    /// it asked for. Hosts dragged out of the Hosts panel are filed where they are dropped
    /// among its folders.
    pub(crate) fn render_hosts_tab(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let view = self.hosts_tabs.views.get(tab_id)?.view.clone();
        let menu = self
            .sidebar
            .update(cx, |sidebar, cx| sidebar.render_outside_menu(cx));
        let (over, dropped, own) = (view.clone(), view.clone(), view.clone());
        let sessions = view.clone();
        Some(
            div()
                .id("hosts-tab")
                .size_full()
                .on_drag_move(cx.listener(
                    move |this, event: &DragMoveEvent<DraggedTreeRow>, _, cx| {
                        let position = event.event.position;
                        let drag = HostDragState {
                            source: this.sidebar.read(cx).drag.source.clone(),
                            // Where the canvas takes the hosts, the tab shows no place.
                            over_canvas: this.tab_motion.canvas.aim.is_some(),
                        };
                        over.update(cx, |tab, cx| {
                            tab.set_host_drag(drag, cx);
                            if event.bounds.contains(&position) {
                                tab.drag_moved(position, cx);
                            } else {
                                tab.drag_left(cx);
                            }
                        });
                    },
                ))
                .on_drop(cx.listener(move |this, _: &DraggedTreeRow, _, cx| {
                    dropped.update(cx, |tab, cx| {
                        tab.drop_dragged(cx);
                        tab.set_host_drag(HostDragState::default(), cx);
                    });
                    this.sidebar.update(cx, |sidebar, cx| {
                        sidebar.take_drag(cx);
                    });
                }))
                // Hosts that set out from the tab itself: it hears where the canvas takes them.
                .on_drag_move(
                    cx.listener(move |this, _: &DragMoveEvent<DraggedHosts>, _, cx| {
                        let drag = HostDragState {
                            source: this.sidebar.read(cx).drag.source.clone(),
                            over_canvas: this.tab_motion.canvas.aim.is_some(),
                        };
                        own.update(cx, |tab, cx| tab.set_host_drag(drag, cx));
                    }),
                )
                // The row of a session in the air, whichever list it left: where the canvas
                // aims it takes what is let go there, and the tab's rows show no place.
                .on_drag_move(
                    cx.listener(move |this, _: &DragMoveEvent<DraggedSession>, _, cx| {
                        let aims = this.tab_motion.canvas.aim.is_some();
                        sessions.update(cx, |tab, cx| tab.set_session_drag_over_canvas(aims, cx));
                    }),
                )
                .child(view)
                .children(menu)
                .into_any_element(),
        )
    }

    #[cfg(test)]
    pub(crate) fn hosts_tab_of(&self, tab_id: &str) -> Option<Entity<HostsTab>> {
        self.hosts_tabs
            .views
            .get(tab_id)
            .map(|kept| kept.view.clone())
    }

    /// What a hosts tab asks of its window.
    fn on_hosts_tab_event(
        &mut self,
        view: &Entity<HostsTab>,
        event: &HostsTabEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = view.downgrade();
        let menu = |this: &mut Self, menu: SidebarMenu, selection, cx: &mut Context<Self>| {
            this.sidebar.update(cx, |sidebar, cx| {
                sidebar.open_menu_outside(menu, selection, tab.clone(), cx)
            });
            cx.notify();
        };
        match event.clone() {
            HostsTabEvent::OpenHost {
                host,
                gesture,
                anchor,
                from_search,
            } => {
                // The list of a host's sessions hangs under what was clicked.
                let position = anchor.map(|bounds| bounds.bottom_left());
                let opened = self.open_host_as(&host, gesture, position, window, cx);
                // While the list asks which session, the search still shows whose they are.
                if from_search && opened {
                    view.update(cx, |tab, cx| tab.clear_search(window, cx));
                }
            }
            // An ordinary terminal where that was asked for, whatever new terminals are
            // set to be.
            HostsTabEvent::OpenLocalTerminal { plain: true } => {
                self.open_plain_terminal(&NewOn::Local, cx)
            }
            HostsTabEvent::OpenLocalTerminal { plain: false } => self.open_local(None, cx),
            HostsTabEvent::QuickConnect(target) => self.on_hosts_panel_action(
                SidebarAction::OpenTypedHost {
                    target,
                    new_session: false,
                },
                window,
                cx,
            ),
            HostsTabEvent::OpenSession(node) => {
                self.on_hosts_panel_action(SidebarAction::OpenSession(node), window, cx)
            }
            HostsTabEvent::CloseSession(node) => {
                self.on_hosts_panel_action(SidebarAction::CloseSession(node), window, cx)
            }
            HostsTabEvent::CloseTabs(ids) => {
                self.on_hosts_panel_action(SidebarAction::CloseTabs(ids), window, cx)
            }
            HostsTabEvent::FoldSessions { key, folded } => {
                self.on_hosts_panel_action(SidebarAction::FoldSessions { key, folded }, window, cx)
            }
            HostsTabEvent::ImportHosts => {
                self.on_hosts_panel_action(SidebarAction::ImportHosts, window, cx)
            }
            // The + of a host where new terminals are set to be asked for: which kind.
            HostsTabEvent::NewSessionMenu {
                host,
                position,
                servers,
            } => menu(
                self,
                SidebarMenu::NewOnHost {
                    on: host.map_or(NewOn::Local, NewOn::Host),
                    servers,
                    position,
                },
                Vec::new(),
                cx,
            ),
            HostsTabEvent::HostMenu {
                host,
                position,
                selection,
                ..
            } => menu(self, SidebarMenu::Host { host, position }, selection, cx),
            HostsTabEvent::FolderMenu { key, position, .. } => {
                menu(self, SidebarMenu::Folder { key, position }, Vec::new(), cx)
            }
            HostsTabEvent::LocalMenu { position } => menu(
                self,
                SidebarMenu::LocalShell {
                    position,
                    profile: None,
                    wsl: false,
                },
                Vec::new(),
                cx,
            ),
            HostsTabEvent::SessionMenu { node, position } => menu(
                self,
                SidebarMenu::Session { node, position },
                Vec::new(),
                cx,
            ),
            HostsTabEvent::AddHost { prefill, group } => self.on_sidebar_action(
                &SidebarAction::NewHost(NewHost {
                    prefill_target: prefill,
                    group,
                    ..NewHost::default()
                }),
                window,
                cx,
            ),
            HostsTabEvent::EditHosts(hosts) => {
                self.on_sidebar_action(&SidebarAction::EditHosts(hosts), window, cx)
            }
            HostsTabEvent::MoveHosts(hosts) => {
                self.on_sidebar_action(&SidebarAction::MoveHosts(hosts), window, cx)
            }
            HostsTabEvent::DeleteHosts(hosts) => {
                self.on_sidebar_action(&SidebarAction::DeleteHosts(hosts), window, cx)
            }
            HostsTabEvent::RunScript { hosts, what } => {
                self.on_sidebar_action(&SidebarAction::RunScript { hosts, what }, window, cx)
            }
            HostsTabEvent::SetView(view) => {
                self.prefs.hosts_tab_view = view;
                self.prefs_changed(cx);
            }
            HostsTabEvent::SetSort(sort) => {
                self.prefs.hosts_tab_sort = sort;
                self.prefs_changed(cx);
            }
            HostsTabEvent::DropHosts(plan) => self.on_sidebar_action(
                &SidebarAction::DropHosts(HostDrop {
                    host_keys: plan.host_keys,
                    path: plan.path,
                    order: plan.order,
                }),
                window,
                cx,
            ),
            // The panel keeps what is in the air for the window: its folders and the tab
            // strips take these hosts as they take the panel's own.
            HostsTabEvent::DragStarted(source) => self.sidebar.update(cx, |sidebar, cx| {
                sidebar.drag.source = Some(source);
                cx.notify();
            }),
            HostsTabEvent::DragEnded => self.sidebar.update(cx, |sidebar, cx| {
                sidebar.take_drag(cx);
            }),
            // The row's one drag (`onDragStart` of `SessionRow.tsx`): the panel's rows of
            // the same host take the session among them, and the window takes it on its
            // panes and rows of tabs, as it takes a row of the panel.
            HostsTabEvent::SessionDragStarted(node) => {
                self.sidebar
                    .update(cx, |sidebar, cx| sidebar.session_row_picked_up(&node, cx));
                self.session_drag_started(&node, cx);
            }
            HostsTabEvent::Environments(key) => self.on_sidebar_action(
                &SidebarAction::Environments(EnvironmentsRequest::Toggle(key)),
                window,
                cx,
            ),
            HostsTabEvent::KeptMark { key, ask } => {
                let ask = match ask {
                    HostMarkAsk::StopConnecting => KeptAsk::StopConnecting,
                    HostMarkAsk::StartServer => KeptAsk::StartServer,
                    // Sign in, try again, or read: each connects for the host's sessions.
                    HostMarkAsk::Connect => KeptAsk::Read,
                };
                self.on_sidebar_action(&SidebarAction::KeptSessions { key, ask }, window, cx);
            }
            HostsTabEvent::UnsavedHost { key, ask } => {
                // A destination that was only typed is opened as it was typed.
                let target = self
                    .rex_host(&key, cx)
                    .and_then(|host| host.profile)
                    .map(|ssh| ssh.target);
                match (ask, target) {
                    (UnsavedAsk::Open { new_session }, Some(target)) => self.on_hosts_panel_action(
                        SidebarAction::OpenTypedHost {
                            target,
                            new_session,
                        },
                        window,
                        cx,
                    ),
                    (UnsavedAsk::NewSessionMenu { position, servers }, Some(target)) => menu(
                        self,
                        SidebarMenu::NewOnHost {
                            on: NewOn::Typed { key, target },
                            servers,
                            position,
                        },
                        Vec::new(),
                        cx,
                    ),
                    (UnsavedAsk::Menu(position), _) => menu(
                        self,
                        SidebarMenu::KeptHost { key, position },
                        Vec::new(),
                        cx,
                    ),
                    (UnsavedAsk::Save, _) => {
                        self.on_sidebar_action(&SidebarAction::SaveKeptHost { key }, window, cx)
                    }
                    // What is no destination opens nothing.
                    (UnsavedAsk::Open { .. } | UnsavedAsk::NewSessionMenu { .. }, None) => {}
                }
            }
            HostsTabEvent::PlaceSession {
                host,
                session,
                target,
                edge,
            } => self.on_sidebar_action(
                &SidebarAction::PlaceSession {
                    host,
                    session,
                    target,
                    edge,
                },
                window,
                cx,
            ),
        }
    }

    /// Hosts dragged out of a hosts tab and dropped on a tab strip open there, as the
    /// panel's do.
    pub(crate) fn drop_tab_hosts(
        &mut self,
        _: &DraggedHosts,
        pane_id: &str,
        beside: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.drop_sidebar_hosts(pane_id, beside, cx);
    }

    /// The row of a session was picked up in a list of the window: each hosts tab takes it
    /// among the sessions of its host from now on.
    pub(crate) fn hosts_tabs_hear_of_session_drag(
        &mut self,
        node: &SessionNode,
        cx: &mut Context<Self>,
    ) {
        for tab in self.hosts_tabs.views.values() {
            tab.view
                .update(cx, |tab, cx| tab.session_drag_begun(node, cx));
        }
    }

    /// The hosts in the air were let go where no hosts tab hears of it (the canvas took
    /// them): none shows a place for them any more.
    pub(crate) fn end_hosts_tab_drag(&mut self, cx: &mut Context<Self>) {
        for tab in self.hosts_tabs.views.values() {
            tab.view.update(cx, |tab, cx| {
                tab.set_host_drag(HostDragState::default(), cx);
            });
        }
    }
}
