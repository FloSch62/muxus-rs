//! A tool in a pane (`components/ToolPane.tsx`): the file browser, port forwarding, source
//! control, the workloads or the readings of a host, shown where its terminal would be.
//! What a tool pane shows is decided in `muxus_app::state::pane_canvas` (`tool_pane_shows`);
//! here are the connection each remote tool pane holds, the frame, and one function for each
//! tool, which is where the package of that tool plugs its panel in.

use std::collections::{HashMap, HashSet};

use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt, dial_connection};
use muxus_app::features::host_monitor::stats_pane::HostStatsPane;
use muxus_app::features::sftp::panel::{SftpPanel, SftpPanelEvent};
use muxus_app::features::sftp::placement::SftpPlace as BrowserPlace;
use muxus_app::features::sftp::tool_pane::{FilesToolPane, files_tool_pane};
use muxus_app::model::SessionProfile;
use muxus_app::state::pane_canvas::{
    ToolConnection, ToolPaneShows, editor_shown, tool_connection, tool_pane_shows,
};
use muxus_app::state::tab_state::{SftpPlace, TabPatch};
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_app::state::workspace_layout::PaneTool;
use muxus_core::protocol::{TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, SessionEvent, SessionHandle};
use muxus_ssh::sftp::local::local_native_path;
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, Context, Div, Entity, IntoElement, ParentElement, Styled, Subscription,
    Task, Window, div,
};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::{Button, ButtonColor, pane_notice};

use crate::ui::canvas::TabShown;
use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;

/// The tool panes' connections and views.
#[derive(Default)]
pub struct ToolPanes {
    /// The connection each remote tool pane holds for itself, by tab.
    leases: HashMap<String, ToolLease>,
    /// The file browsers of the tool panes, by tab.
    files: HashMap<String, FilesPane>,
    /// The readings of the statistics panes, by tab. A pane keeps its last readings while
    /// its tab is behind another or has lost its connection.
    stats: HashMap<String, Entity<HostStatsPane>>,
}

/// A tool pane's own lease on an SSH connection without a shell (`useToolConnection`).
struct ToolLease {
    /// What was dialed, and the request to connect it answers (`reconnectRequest`): a pane
    /// that is asked to connect again lets go of the lease and dials anew.
    profile: SessionProfile,
    request: u32,
    /// Dials, then holds the connection until it goes away. Dropping it lets go of both.
    _task: Task<()>,
}

/// Lets go of a dialed connection when the pane that held it is gone.
struct HeldConnection(SessionHandle);

impl Drop for HeldConnection {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// The file browser of a tool pane, on the connection it lists.
struct FilesPane {
    conn_id: String,
    panel: Entity<SftpPanel>,
    shown: bool,
    /// What the browser asks for, and where it is.
    _subscriptions: [Subscription; 2],
}

/// A browser's place as a tab keeps it (`sftpPlace`).
fn tab_place(place: BrowserPlace) -> SftpPlace {
    SftpPlace {
        path: place.path,
        expanded: (!place.expanded.is_empty()).then_some(place.expanded),
        followed_path: place.followed_path,
    }
}

/// The place a tab kept, as a browser opens at it.
fn browser_place(place: &SftpPlace) -> BrowserPlace {
    BrowserPlace {
        path: place.path.clone(),
        expanded: place.expanded.clone().unwrap_or_default(),
        followed_path: place.followed_path.clone(),
    }
}

impl AppShell {
    /// Bring the tool panes' connections and views in line with the tabs. A tool of this
    /// computer is connected as it is; a tool of an SSH host holds a connection of its own,
    /// which lasts as long as the pane, whatever happens to the host's terminals
    /// (`useToolConnection`). `in_view` are the tabs on screen: a tool behind another tab
    /// reads nothing.
    pub(crate) fn sync_tool_panes(
        &mut self,
        in_view: &HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut local = Vec::new();
        let mut remote: HashMap<String, (SessionProfile, u32)> = HashMap::new();
        for tab in &self.tabs.tabs {
            match (tool_connection(tab), &tab.profile) {
                (ToolConnection::Local, _) if tab.status != TabStatus::Connected => {
                    local.push(tab.id.clone())
                }
                (ToolConnection::Lease, Some(profile)) => {
                    remote.insert(tab.id.clone(), (profile.clone(), tab.reconnect_request));
                }
                _ => {}
            }
        }
        let mut changed = false;
        for id in local {
            changed |= self.tabs.update(
                &id,
                TabPatch {
                    status: Some(TabStatus::Connected),
                    ..Default::default()
                },
            );
        }
        self.canvas.tools.leases.retain(|id, lease| {
            remote.get(id).is_some_and(|(profile, request)| {
                lease.request == *request && &lease.profile == profile
            })
        });
        // Without a backend (the scenes of the documentation) nothing is dialed and nothing is
        // browsed.
        if let Some(backend) = self.data.backend() {
            for (id, (profile, request)) in remote {
                if self.canvas.tools.leases.contains_key(&id) {
                    continue;
                }
                let Some(task) = self.hold_tool_connection(&id, &profile, backend.clone(), cx)
                else {
                    continue;
                };
                self.canvas.tools.leases.insert(
                    id,
                    ToolLease {
                        profile,
                        request,
                        _task: task,
                    },
                );
            }
            self.sync_file_panes(in_view, window, cx);
            self.sync_stats_panes(in_view, &backend, cx);
        }
        if changed {
            self.tabs_changed(cx);
        }
    }

    /// Dial a connection without a shell for a tool pane and hold it (`dialProfile` with the
    /// window's dial prompts). The tab learns of the connection once it is there, and of its
    /// loss with the reason the server gave.
    fn hold_tool_connection(
        &mut self,
        tab_id: &str,
        profile: &SessionProfile,
        backend: Backend,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let SessionProfile::Ssh(ssh) = profile else {
            return None;
        };
        let mut ssh = ssh.clone();
        // Read at send time, the way a terminal's connection does.
        ssh.keepalive_interval_seconds = self.prefs.ssh_keepalive_field();
        let message = TerminalClientMessage::Dial {
            profile: ssh,
            quiet: None,
        };
        let tab_id = tab_id.to_owned();
        // The sign-in and host-key questions are asked in this window, under the pane's name.
        let key = format!("tool:{tab_id}");
        let asker = cx.entity().downgrade();
        let async_cx = cx.to_async();
        Some(cx.spawn(async move |weak, cx| {
            let ask_key = key.clone();
            let dialed = dial_connection(
                &backend,
                message,
                |_| {},
                |prompt| {
                    let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
                    let key = ask_key.clone();
                    let prompt = match prompt {
                        DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                        DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                    };
                    let mut async_cx = async_cx.clone();
                    let asker = asker.clone();
                    async move {
                        let _ = asker.update(&mut async_cx, |this, cx| {
                            this.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply)), cx)
                        });
                        // A question taken back (the pane closed) cancels the dial.
                        answer.recv().await.unwrap_or(DialAnswer::Auth(None))
                    }
                },
            )
            .await;
            // A dial that gave up takes its waiting questions with it.
            let _ = weak.update(cx, |this, cx| this.close_prompts_of(&key, cx));
            let (session, conn_id) = match dialed {
                Ok(dialed) => dialed,
                Err(reason) => {
                    let _ = weak.update(cx, |this, cx| {
                        this.tool_connection_lost(&tab_id, Some(reason), cx)
                    });
                    return;
                }
            };
            let held = HeldConnection(session);
            let sftp_available = backend
                .connections_list()
                .await
                .ok()
                .and_then(|list| {
                    list.connections
                        .into_iter()
                        .find(|connection| connection.id == conn_id)
                })
                .map(|connection| connection.sftp_available);
            let _ = weak.update(cx, |this, cx| {
                this.tabs.update(
                    &tab_id,
                    TabPatch {
                        status: Some(TabStatus::Connected),
                        conn_id: Some(Some(conn_id)),
                        sftp_available: Some(sftp_available),
                        failure_reason: Some(None),
                        ..Default::default()
                    },
                );
                this.tabs_changed(cx);
            });
            let mut reason = None;
            loop {
                match held.0.next_event().await {
                    Some(SessionEvent::Message(TerminalServerMessage::Exit {
                        message, ..
                    })) => {
                        reason = message.filter(|message| !message.is_empty());
                    }
                    Some(SessionEvent::Closed { .. }) | None => break,
                    Some(_) => {}
                }
            }
            let _ = weak.update(cx, |this, cx| {
                this.tool_connection_lost(&tab_id, reason, cx)
            });
        }))
    }

    /// The connection of a tool pane did not come about, or went away (`lost`).
    fn tool_connection_lost(
        &mut self,
        tab_id: &str,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.tabs.update(
            tab_id,
            TabPatch {
                status: Some(TabStatus::Closed),
                conn_id: Some(None),
                failure_reason: Some(Some(
                    reason.unwrap_or_else(|| "Connection closed".to_owned()),
                )),
                ..Default::default()
            },
        );
        self.tabs_changed(cx);
    }

    /// Keep a file browser for every file pane that has files to show: this computer's for a
    /// local session, else the ones of the pane's own connection (`Files` of `ToolPane`).
    fn sync_file_panes(
        &mut self,
        in_view: &HashSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut wanted: HashMap<String, (String, FilesToolPane)> = HashMap::new();
        for tab in &self.tabs.tabs {
            if tab.tool != Some(PaneTool::Files) {
                continue;
            }
            let ToolPaneShows::Tool { conn_id, .. } = tool_pane_shows(tab) else {
                continue;
            };
            let pane = FilesToolPane {
                conn_id: tab.conn_id.clone(),
                local: matches!(tab.profile, Some(SessionProfile::Local(_))),
                tab_id: tab.id.clone(),
                title: tab.title.clone(),
                shown: in_view.contains(&tab.id) && !editor_shown(tab),
                place: tab.sftp_place.as_ref().map(browser_place),
                terminal_cwd: tab.terminal_cwd.clone(),
            };
            wanted.insert(tab.id.clone(), (conn_id, pane));
        }
        // A browser whose connection went away tells a transfer under way before it closes.
        let kept = |tab_id: &String, pane: &FilesPane| {
            wanted.get(tab_id).map(|(conn_id, _)| conn_id) == Some(&pane.conn_id)
        };
        for (tab_id, pane) in &self.canvas.tools.files {
            if !kept(tab_id, pane) {
                pane.panel.update(cx, |panel, cx| panel.connection_lost(cx));
            }
        }
        self.canvas
            .tools
            .files
            .retain(|tab_id, pane| kept(tab_id, pane));
        for (tab_id, (conn_id, pane)) in wanted {
            if let Some(existing) = self.canvas.tools.files.get_mut(&tab_id) {
                if existing.shown != pane.shown {
                    existing.shown = pane.shown;
                    existing
                        .panel
                        .update(cx, |panel, cx| panel.set_shown(pane.shown, cx));
                }
                continue;
            }
            let Some(panel) = files_tool_pane(&pane, window, cx) else {
                continue;
            };
            let id = tab_id.clone();
            let asks = cx.subscribe(&panel, move |this, _, event: &SftpPanelEvent, cx| {
                this.on_files_pane_event(&id, event, cx)
            });
            let id = tab_id.clone();
            let place = cx.observe(&panel, move |this, panel, cx| {
                let place = panel.read(cx).place_now();
                this.keep_files_place(&id, place, cx)
            });
            self.canvas.tools.files.insert(
                tab_id,
                FilesPane {
                    conn_id,
                    panel,
                    shown: pane.shown,
                    _subscriptions: [asks, place],
                },
            );
        }
    }

    /// `onOpenFile` of a files pane: the file opens above the pane. The editor's temporary
    /// tab is the editor's to build: until then a file that is only looked at opens like any
    /// other.
    fn on_files_pane_event(
        &mut self,
        tab_id: &str,
        event: &SftpPanelEvent,
        cx: &mut Context<Self>,
    ) {
        let (SftpPanelEvent::OpenFile(path) | SftpPanelEvent::PreviewFile(path)) = event else {
            return;
        };
        // A local session's files are this computer's, named as it names them.
        let local = self
            .tabs
            .tab(tab_id)
            .is_some_and(|tab| matches!(tab.profile, Some(SessionProfile::Local(_))));
        let path = if local {
            local_native_path(path, cfg!(windows)).unwrap_or_else(|| path.clone())
        } else {
            path.clone()
        };
        self.open_editor(tab_id, &path, cx);
    }

    /// `keepPlace`: where the browser of a files pane is, is kept on its tab, so the pane
    /// opens there again.
    fn keep_files_place(&mut self, tab_id: &str, place: BrowserPlace, cx: &mut Context<Self>) {
        let place = tab_place(place);
        let moved = self
            .tabs
            .tab(tab_id)
            .is_some_and(|tab| tab.sftp_place.as_ref() != Some(&place));
        if moved
            && self.tabs.update(
                tab_id,
                TabPatch {
                    sftp_place: Some(Some(place)),
                    ..Default::default()
                },
            )
        {
            self.tabs_changed(cx);
        }
    }

    /// Keep the readings of every statistics pane, and tell each whether it is looked at
    /// (`HostStatsPane connId visible`): a pane behind another tab, in a window out of
    /// sight or without its connection reads nothing, and keeps what it read last.
    fn sync_stats_panes(
        &mut self,
        in_view: &HashSet<String>,
        backend: &Backend,
        cx: &mut Context<Self>,
    ) {
        let mut wanted: HashMap<String, Option<String>> = HashMap::new();
        for tab in &self.tabs.tabs {
            if tab.tool != Some(PaneTool::Stats) {
                continue;
            }
            let looked_at = self.window_visible && in_view.contains(&tab.id) && !editor_shown(tab);
            let conn_id = match tool_pane_shows(tab) {
                ToolPaneShows::Tool { conn_id, .. } if looked_at => Some(conn_id),
                _ => None,
            };
            wanted.insert(tab.id.clone(), conn_id);
        }
        self.canvas
            .tools
            .stats
            .retain(|tab_id, _| wanted.contains_key(tab_id));
        let focused = self.window_active;
        for (tab_id, conn_id) in wanted {
            let pane = self
                .canvas
                .tools
                .stats
                .entry(tab_id)
                .or_insert_with(|| cx.new(|_| HostStatsPane::new(backend.clone())))
                .clone();
            pane.update(cx, |pane, cx| {
                pane.sync(
                    conn_id.as_deref().unwrap_or_default(),
                    conn_id.is_some(),
                    focused,
                    cx,
                )
            });
        }
    }

    /// The file browser of a files pane, once it has files to show.
    #[cfg(test)]
    pub(crate) fn files_pane(&self, tab_id: &str) -> Option<Entity<SftpPanel>> {
        self.canvas
            .tools
            .files
            .get(tab_id)
            .map(|pane| pane.panel.clone())
    }

    /// The readings of a statistics pane.
    #[cfg(test)]
    pub(crate) fn stats_pane(&self, tab_id: &str) -> Option<Entity<HostStatsPane>> {
        self.canvas.tools.stats.get(tab_id).cloned()
    }

    /// What a tool puts in the heading of its pane (`PanelActionsSlotContext`: the buttons
    /// of its panel's title row, which the pane does not draw): the file browser's few
    /// actions.
    pub(crate) fn tool_pane_actions(
        &mut self,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match self.canvas.tools.files.get(&tab.id) {
            Some(pane) => pane.panel.update(cx, |panel, cx| panel.header_actions(cx)),
            None => Vec::new(),
        }
    }

    /// `ToolPane`: the tool of a tab, or what the pane says while it has nothing to show.
    /// `visible` is false while an open file is in front of the tool.
    pub(crate) fn render_tool_pane(
        &mut self,
        tab: &TerminalTab,
        _tool: PaneTool,
        visible: bool,
        shown: TabShown,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let (tool, conn_id) = match tool_pane_shows(tab) {
            ToolPaneShows::Notice { message, connect } => {
                let action = connect.then(|| {
                    let id = tab.id.clone();
                    Button::new("tool-pane-connect", "Connect")
                        .outlined()
                        .color(ButtonColor::Inherit)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.tabs.reconnect(&[id.as_str()], None);
                            this.tabs_changed(cx);
                        }))
                        .into_any_element()
                });
                return pane_notice(&theme, message, action).into_any_element();
            }
            ToolPaneShows::Nothing => return tool_sheet(cx).into_any_element(),
            ToolPaneShows::Tool { tool, conn_id } => (tool, conn_id),
        };
        let panel = match tool {
            PaneTool::Files => self.render_files_tool(tab, &conn_id, shown, window, cx),
            PaneTool::Ports => self.render_ports_tool(tab, &conn_id, visible, cx),
            PaneTool::Git => self.render_git_tool(tab, visible, cx),
            PaneTool::Workloads => self.render_workloads_tool(tab, &conn_id, visible, cx),
            PaneTool::Stats => self.render_stats_tool(tab, &conn_id, cx),
            PaneTool::New => None,
        };
        tool_sheet(cx).children(panel).into_any_element()
    }

    /// The file browser (`SftpPanel` of a tab with `tool: files`): the browser of
    /// `features::sftp` (`tool_pane::files_tool_pane`), filling the pane, on the pane's own
    /// connection or, for a local session, on this computer's files. It is kept by
    /// `sync_file_panes`, which hands it the place the tab kept (`tab.sftp_place`) and the
    /// folder to start in (`tab.terminal_cwd`), and keeps its place and opens its files.
    fn render_files_tool(
        &mut self,
        tab: &TerminalTab,
        _conn_id: &str,
        _shown: TabShown,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let pane = self.canvas.tools.files.get(&tab.id)?;
        Some(
            div()
                .size_full()
                .flex()
                .child(pane.panel.clone())
                .into_any_element(),
        )
    }

    /// Port forwarding of one connection (`ForwardingPanel connId` of a tab with `tool:
    /// ports`). The panel of `features::forwarding` lists the tunnels of the whole window
    /// beside the canvas and cannot be told a connection, so nothing is shown yet: the panel
    /// for one connection plugs in here.
    fn render_ports_tool(
        &mut self,
        _tab: &TerminalTab,
        _conn_id: &str,
        _visible: bool,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// Source control of the folder a session is in (`SourceControlPanel tabId shown` of a
    /// tab with `tool: git`). There is no source control on this branch yet: its panel plugs
    /// in here, for `tab.id`.
    fn render_git_tool(
        &mut self,
        _tab: &TerminalTab,
        _visible: bool,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        None
    }

    /// The containers and virtual machines of one host (`HostWorkloads`: `EnvironmentsPanel
    /// fixedHostKey` of a tab with `tool: workloads`). The panel of `features::environments`
    /// shows what the window's hub is set to and cannot be fixed to a host, so the pane says
    /// what upstream says until the host is found: the panel for one host plugs in here, for
    /// the host `tab.profile` names.
    fn render_workloads_tool(
        &mut self,
        _tab: &TerminalTab,
        _conn_id: &str,
        _visible: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(pane_notice(cx.theme(), "Looking up host…", None).into_any_element())
    }

    /// The readings of one host (`HostStatsPane connId visible` of a tab with `tool: stats`):
    /// the pane of `features::host_monitor::stats_pane`, which `sync_stats_panes` keeps and
    /// tells what to read. Without a backend (the scenes of the documentation) the pane says
    /// what it says before its first reading.
    fn render_stats_tool(
        &mut self,
        tab: &TerminalTab,
        _conn_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match self.canvas.tools.stats.get(&tab.id) {
            Some(pane) => div()
                .size_full()
                .flex()
                .flex_col()
                .child(pane.clone())
                .into_any_element(),
            None => pane_notice(cx.theme(), "Reading statistics…", None).into_any_element(),
        })
    }
}

/// The frame of a tool (`Stack` of `ToolPane`): the pane's height, on the sheet's color.
fn tool_sheet(cx: &mut Context<AppShell>) -> Div {
    div()
        .size_full()
        .min_w_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(cx.theme().palette.sidebar_sheet)
}
