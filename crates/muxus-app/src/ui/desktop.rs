//! Launches handed over by later processes and the command line this one started with
//! (`deliverCommandLineLaunch` in `electron/src/main.ts`, `CommandLineLaunchHandler.tsx`),
//! and what the desktop shell follows of the main windows: which stay on top, and which are
//! asked about files with unsaved edits before the app quits or restarts to update.

use std::rc::Rc;

use muxus_app::features::desktop::events::{DesktopEvent, DesktopEvents};
use muxus_app::features::desktop::launch::{LaunchHost, PlannedAction, PlannedLaunch, plan_launch};
use muxus_app::features::desktop::unsaved_files::{WindowKey, WindowQuestions};
use muxus_app::features::desktop::{always_on_top, unsaved_files};
use muxus_app::features::sftp::editor::registry::confirm_discard_all_remote_editors;
use muxus_app::hosts::ManagedHost;
use muxus_app::state::tabs::TabPatch;
use muxus_core::api::{CommandLineLaunch, ManagedHostRef};
use muxus_ui::gpui_kit::{App, AsyncApp, Context, Entity, Task, Window};
use muxus_ui::theme::Status;

use crate::ui::features::{active_shell, focus_shell_window, shells};
use crate::ui::shell::AppShell;

/// Start what the desktop shell follows through the whole run, before the first window
/// opens: every main window gets its switch to stay on top (a new one starts on top when
/// the one used last is), and quitting or a restart to update asks each of them about its
/// files with unsaved edits. A window's own close asks through its shell.
pub fn install(cx: &mut App) {
    muxus_app::features::desktop::install(cx);
    unsaved_files::set_window_questions(
        WindowQuestions {
            app_windows: Rc::new(|cx| {
                shells(cx)
                    .iter()
                    .filter_map(|shell| shell.read(cx).window_handle)
                    .map(|window| window.window_id().as_u64())
                    .collect()
            }),
            focus: Rc::new(|window, cx| {
                if let Some(shell) = shell_of_window(window, cx) {
                    focus_shell_window(&shell, cx);
                }
            }),
            ask: Rc::new(|window, cx| {
                let asked = shell_of_window(window, cx).and_then(|shell| {
                    let handle = shell.read(cx).window_handle?;
                    handle
                        .update(cx, |_, window, cx| {
                            shell.update(cx, |shell, cx| shell.ask_about_unsaved_files(window, cx))
                        })
                        .ok()
                });
                // A window that cannot be asked has nothing to keep.
                asked.unwrap_or_else(|| Task::ready(true))
            }),
        },
        cx,
    );
    cx.observe_new::<AppShell>(|_, window, cx| {
        let Some(window) = window else {
            return;
        };
        always_on_top::watch(window, cx);
        if window.is_window_active() {
            always_on_top::used(window, cx);
        }
        cx.observe_window_activation(window, |_, window, cx| {
            if window.is_window_active() {
                always_on_top::used(window, cx);
            } else {
                // Another window came forward, perhaps one that just opened: one without a
                // switch of its own is on top while any main window is.
                always_on_top::settle_now(cx);
            }
        })
        .detach();
    })
    .detach();
}

/// The shell of the main window with this number.
fn shell_of_window(window: WindowKey, cx: &App) -> Option<Entity<AppShell>> {
    shells(cx).into_iter().find(|shell| {
        shell
            .read(cx)
            .window_handle
            .is_some_and(|handle| handle.window_id().as_u64() == window)
    })
}

/// Handle the desktop events of the whole run.
pub fn listen(events: DesktopEvents, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(event) = events.recv().await {
            cx.update(|cx| deliver(event, cx));
        }
    })
    .detach();
}

/// Perform one launch or focus request (`deliverCommandLineLaunch`): from a later process, or
/// from a Dock menu entry.
pub fn deliver(event: DesktopEvent, cx: &mut App) {
    // A running Muxus asked for another, empty window (`--new-window`).
    if matches!(event, DesktopEvent::Launch(CommandLineLaunch::NewWindow)) {
        crate::ui::open_main_window(crate::ui::MainWindowLaunch::Blank, cx);
        return;
    }
    let Some(shell) = active_shell(cx) else {
        return;
    };
    focus_shell_window(&shell, cx);
    if let DesktopEvent::Launch(launch) = event {
        shell.update(cx, |shell, cx| shell.run_launch(launch, cx));
    }
}

impl AppShell {
    /// The question closing a tab asks, for every file of this window with unsaved edits
    /// (`muxus:unsaved-files-question`): true once their text may go.
    fn ask_about_unsaved_files(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let key = window.window_handle().window_id().as_u64();
        let Some(context) = self.closing_context(cx) else {
            return Task::ready(true);
        };
        cx.spawn_in(window, async move |_, _| {
            confirm_discard_all_remote_editors(Some(key), context).await
        })
    }

    /// What a further main window was opened for.
    pub fn start_window_launch(
        &mut self,
        launch: crate::ui::MainWindowLaunch,
        cx: &mut Context<Self>,
    ) {
        match launch {
            crate::ui::MainWindowLaunch::Host(host) => {
                self.connect_host(&host, None, cx);
                self.tabs_changed(cx);
            }
            crate::ui::MainWindowLaunch::Session {
                profile,
                title,
                auto_title,
                color,
            } => {
                let launch = muxus_core::api::AppWindowLaunch::Session {
                    profile: *profile,
                    title,
                    auto_title,
                    color,
                };
                muxus_app::state::session_actions::open_session_launch(&mut self.tabs, launch);
                self.tabs_changed(cx);
            }
            // `receiveTabTransfer(transferId, activePaneId)` of `main.tsx`: the tab joins the
            // pane in focus, which is where a place outside of all the window has leads.
            crate::ui::MainWindowLaunch::Tab { tab, transfer } => {
                let nowhere = muxus_ui::gpui_kit::point(
                    muxus_ui::gpui_kit::px(-1.),
                    muxus_ui::gpui_kit::px(-1.),
                );
                self.adopt_tab(*tab, transfer, nowhere, cx);
            }
            // The workspace runtime restores or creates it (its initial selection).
            crate::ui::MainWindowLaunch::Workspace { name, .. } => self.workspace_name = name,
            crate::ui::MainWindowLaunch::Blank => {}
        }
    }

    /// Resolve a launch against the backend's catalogs, then perform it here.
    pub fn run_launch(&mut self, launch: CommandLineLaunch, cx: &mut Context<Self>) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let planned = plan_launch(&backend, &launch).await;
            let _ = this.update(cx, |this, cx| this.perform_launch(planned, cx));
        })
        .detach();
    }

    fn launch_host(&self, host: &LaunchHost) -> Option<ManagedHost> {
        match &host.host {
            ManagedHostRef::Ssh { alias } => self
                .catalog
                .ssh
                .hosts
                .iter()
                .find(|entry| &entry.alias == alias)
                .cloned()
                .map(ManagedHost::ssh),
            ManagedHostRef::Profile { id } => self
                .catalog
                .profiles
                .iter()
                .find(|profile| &profile.id == id)
                .cloned()
                .map(ManagedHost::profile),
        }
    }

    pub fn perform_launch(&mut self, planned: PlannedLaunch, cx: &mut Context<Self>) {
        let mut failed = false;
        match planned.action {
            PlannedAction::ConnectTarget { target } => {
                self.connect_to_target(&target, &target, None, cx);
            }
            PlannedAction::OpenProfile {
                profile,
                title,
                color,
            } => {
                let id = self.tabs.open(*profile, title);
                if color.is_some() {
                    self.tabs.update(
                        &id,
                        TabPatch {
                            color: Some(color),
                            ..Default::default()
                        },
                    );
                }
            }
            PlannedAction::ConnectHost { host } => match self.launch_host(&host) {
                Some(host) => {
                    self.connect_host(&host, None, cx);
                }
                None => failed = true,
            },
            PlannedAction::LaunchFolder { hosts, .. } => {
                let hosts: Vec<ManagedHost> = hosts
                    .iter()
                    .filter_map(|host| self.launch_host(host))
                    .collect();
                for host in hosts {
                    self.connect_host(&host, None, cx);
                }
            }
            PlannedAction::OpenWorkspace { workspace } => {
                self.open_workspace_by_id(&workspace.id, &workspace.name, cx);
            }
            PlannedAction::Fail => failed = true,
        }
        if let Some(toast) = planned.toast {
            let status = if failed { Status::Error } else { Status::Info };
            self.show_toast(status, toast, cx);
        }
        self.tabs_changed(cx);
    }
}
