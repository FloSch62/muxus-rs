//! The quick launcher (`QuickLauncherDialog.tsx`) and starting saved tunnels from it.

use std::time::Instant;

use muxus_app::features::desktop::always_on_top;
use muxus_app::features::forwarding::start::{self as tunnels, DialAnswer, DialPrompt};
use muxus_app::features::launcher::catalog::LauncherAction;
use muxus_app::features::launcher::sessions::open_default_local_terminal;
use muxus_app::features::launcher::{
    LauncherContext, LauncherEvent, QuickLauncher, open_quick_launcher,
};
use muxus_app::model::SessionProfile;
use muxus_app::state::ui::SidebarView;
use muxus_core::api::TunnelRecord;
use muxus_ui::gpui_kit::{Context, Entity, Window};
use muxus_ui::theme::Status;

use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;

/// The sign-in questions of the tunnels the quick launcher starts are queued under keys that
/// begin with this, and go with the launcher (`useDialPrompts` in `QuickLauncherDialog`).
pub(crate) const LAUNCHER_TUNNEL_PROMPTS: &str = "launcher-tunnel:";

impl AppShell {
    /// What the launcher needs to know about this window.
    fn launcher_context(&mut self, window: &Window, cx: &mut Context<Self>) -> LauncherContext {
        LauncherContext {
            environments: self.environment_launch_items(cx),
            tabs: self.tabs.tabs.clone(),
            active_id: self.tabs.active_id.clone(),
            recent_tab_ids: self.tabs.recent_tab_ids().to_vec(),
            editing_host: self
                .overlays
                .iter()
                .any(|overlay| overlay.key == "host-editor"),
            always_on_top: always_on_top::is_on_top(window, cx).unwrap_or(false),
            shown_command_group: self.shown_command_group(cx),
            wsl_shell_profiles: self.sidebar.read(cx).wsl_shell_profiles(),
            workspaces: self.workspaces.clone(),
        }
    }

    /// `setQuickLauncherOpen(true)` (Ctrl+K).
    pub fn open_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let context = self.launcher_context(window, cx);
        let launcher = open_quick_launcher(backend, context, window, cx);
        self.mount_overlay(
            "launcher",
            launcher,
            window,
            cx,
            |this, _, event: &LauncherEvent, window, cx| this.on_launcher_event(event, window, cx),
        );
    }

    pub(crate) fn on_launcher_event(
        &mut self,
        event: &LauncherEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.clone() {
            LauncherEvent::Close => {
                self.close_overlay("launcher", window, cx);
                return;
            }
            LauncherEvent::ActivateTab { tab_id, reconnect } => {
                self.tabs.activate(&tab_id);
                if reconnect {
                    self.tabs.reconnect(&[tab_id.as_str()], None);
                }
            }
            LauncherEvent::ActivateEditor { tab_id, path } => {
                self.tabs.activate(&tab_id);
                self.tabs.activate_editor(&tab_id, &path);
            }
            LauncherEvent::ConnectHost(host) => {
                self.connect_host(&host, None, cx);
            }
            LauncherEvent::ConnectTarget(target) => {
                self.connect_to_target(&target, &target, None, cx);
            }
            LauncherEvent::OpenLocalShell(profile) => {
                self.open_shell_profile(&profile, None, false, cx);
            }
            LauncherEvent::OpenHistory { query, selected_id } => {
                self.open_history(&query, Some(selected_id), window, cx);
            }
            LauncherEvent::Action(action) => self.run_launcher_action(action, window, cx),
            LauncherEvent::RunKeyCommand(id) => {
                self.close_overlay("launcher", window, cx);
                self.run_command(&id, window, cx);
            }
            LauncherEvent::StartTunnel(tunnel) => self.start_tunnel(tunnel, cx),
            LauncherEvent::OpenEnvironment(launch) => self.launch_environment(*launch, cx),
        }
        self.tabs_changed(cx);
    }

    fn run_launcher_action(
        &mut self,
        action: LauncherAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay("launcher", window, cx);
        match action {
            LauncherAction::NewLocal => self.open_local(None, cx),
            LauncherAction::NewHost => self.add_host(None, window, cx),
            LauncherAction::SharedSessions => self.open_shared_sessions_link(None, window, cx),
            LauncherAction::Settings => self.open_settings(None, cx),
            LauncherAction::Workspaces => self.open_workspaces(window, cx),
            LauncherAction::History => self.open_history("", None, window, cx),
            LauncherAction::Commands => self.open_command_buttons(window, cx),
            LauncherAction::Tunnels => self.set_forwarding_open(true, cx),
            LauncherAction::Environments => {
                if let Some(hub) = self.environments_hub(cx) {
                    hub.update(cx, |hub, cx| {
                        hub.set_panel(muxus_app::features::environments::hub::PanelScope::All, cx)
                    });
                }
            }
            LauncherAction::SourceControl => self.show_source_control(cx),
            LauncherAction::Sftp => {
                // `fileBrowserConnection(tab)`: a local session's files are this computer's,
                // an SSH session's are its connection's while the server offers SFTP.
                if let Some(tab) = self.tabs.active_tab().cloned()
                    && match &tab.profile {
                        Some(SessionProfile::Local(_)) => true,
                        Some(_) => {
                            tab.conn_id.as_deref().is_some_and(|id| !id.is_empty())
                                && tab.sftp_available != Some(false)
                        }
                        None => false,
                    }
                {
                    self.toggle_file_browser(&tab.id, cx);
                }
            }
        }
    }

    /// `ui.setSidebarView('source-control')`: the sidebar shows its Source control view.
    fn show_source_control(&mut self, cx: &mut Context<Self>) {
        self.set_sidebar_view(SidebarView::SourceControl, cx);
    }

    /// `toggleTunnel` of the quick launcher: `startTunnel` with its sign-in questions going
    /// through this window's prompt dialogs. A sign-in the person cancelled says nothing.
    /// The launcher waits for the outcome, and a launcher that goes meanwhile takes the
    /// questions still waiting with it (`AppShell::overlay_gone`). Only the launcher that
    /// started the tunnel hears how it went (`setBusyResultId` of the dialog that asked):
    /// one opened since, at work on the same tunnel again, waits for its own start.
    pub fn start_tunnel(&mut self, tunnel: TunnelRecord, cx: &mut Context<Self>) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let asked = self.launcher().map(|launcher| launcher.downgrade());
        #[cfg(test)]
        {
            self.tunnel_starts += 1;
        }
        let keepalive = Some(self.prefs.ssh_keepalive_interval_seconds);
        let this = cx.entity().downgrade();
        let async_cx = cx.to_async();
        cx.spawn(async move |weak, cx| {
            let name = tunnel.name.clone().unwrap_or_else(|| tunnel.target.clone());
            let key = format!("{LAUNCHER_TUNNEL_PROMPTS}{}", tunnel.id);
            let result = tunnels::start(
                &backend,
                &tunnel,
                keepalive,
                |_| {},
                |prompt| {
                    let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
                    let key = key.clone();
                    let prompt = match prompt {
                        DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                        DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                    };
                    let mut async_cx = async_cx.clone();
                    let this = this.clone();
                    async move {
                        let _ = this.update(&mut async_cx, |this, cx| {
                            this.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply)), cx)
                        });
                        answer.recv().await.unwrap_or(DialAnswer::Auth(None))
                    }
                },
            )
            .await;
            let _ = weak.update(cx, |this, cx| {
                #[cfg(test)]
                {
                    this.tunnel_starts -= 1;
                }
                this.refresh_forwards(cx);
                if this.launcher().map(|launcher| launcher.downgrade()) == asked {
                    this.launcher_tunnel_settled(&tunnel.id, result.is_ok(), cx);
                }
                match result {
                    Ok(_) => {
                        this.show_toast(Status::Success, format!("Started tunnel “{name}”."), cx)
                    }
                    // `DialError.cancelled`: the person gave up on the sign-in.
                    Err(error) if error.cancelled => {}
                    Err(error) => this.show_toast(Status::Error, error.message, cx),
                }
            });
        })
        .detach();
    }

    /// The launcher that waits for a tunnel hears how its start went: it goes with a tunnel
    /// that started and stays for one that did not.
    pub(crate) fn launcher_tunnel_settled(
        &mut self,
        tunnel_id: &str,
        started: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(launcher) = self.launcher() {
            launcher.update(cx, |launcher, cx| {
                launcher.tunnel_settled(tunnel_id, started, cx)
            });
        }
    }

    /// The quick launcher while it is open.
    pub(crate) fn launcher(&self) -> Option<Entity<QuickLauncher>> {
        self.overlays
            .iter()
            .find(|overlay| overlay.key == "launcher")
            .and_then(|overlay| overlay.view.clone().downcast::<QuickLauncher>().ok())
    }

    /// `openLocalTerminal`: the default local shell (in place of a blank tab).
    pub fn open_local(&mut self, replace: Option<&str>, cx: &mut Context<Self>) {
        // Where new terminals are Rex or tmux sessions and that server is here, it is one
        // of those.
        if self.open_kept_local(replace, cx).is_some() {
            self.tabs_changed(cx);
            return;
        }
        open_default_local_terminal(
            &mut self.tabs,
            &mut self.launch_guard,
            &self.prefs,
            replace,
            Instant::now(),
        );
        self.tabs_changed(cx);
    }
}
