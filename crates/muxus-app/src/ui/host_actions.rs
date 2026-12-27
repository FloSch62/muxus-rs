//! What the sidebar's host and folder actions do in the window (`SessionSidebar.tsx`,
//! `HostContextMenu.tsx`, `FolderContextMenu.tsx`, `useHostActions.ts`,
//! `host-sftp-action.ts`): the host editors and dialogs of `features::host_editor`, deletes
//! behind a confirmation, order writes, and what a menu's row opens or connects.

use std::time::Instant;

use muxus_app::features::host_editor::dialogs::bulk::{BulkEditEvent, open_bulk_edit};
use muxus_app::features::host_editor::dialogs::folder::{FolderDialogEvent, open_folder_dialog};
use muxus_app::features::host_editor::dialogs::launch_group::{
    LaunchGroupEvent, LaunchTarget, launch_toast, open_launch_group,
};
use muxus_app::features::host_editor::dialogs::organize::{OrganizeEvent, open_organize};
use muxus_app::features::host_editor::logic::folder::FolderDialogState;
use muxus_app::features::host_editor::services::{
    self, ConnectTarget, delete_folder_question, delete_hosts_question, delete_question,
};
use muxus_app::features::host_editor::view::{
    HostEditorEvent, HostEditorTarget, NewHost, open_host_editor,
};
use muxus_app::features::settings::{SettingsSection, SettingsTarget};
use muxus_app::features::tmux::names::server_name;
use muxus_app::features::web_hosts::web_page;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::host_sessions::tab_host_key;
use muxus_app::hosts::managed::alphabetize_managed_hosts;
use muxus_app::hosts::tree::{all_containers, is_descendant_path, is_same_path, sibling_host_keys};
use muxus_app::sidebar::folder_mutations::{delete_folder_plan, move_hosts_plan};
use muxus_app::state::session_actions::{
    connect_managed_host, connect_target, open_hosts_question, open_managed_hosts,
    session_set_entry,
};
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_core::api::HostOrderRequest;
use muxus_ui::gpui_kit::{App, AppContext, Context, Window};
use muxus_ui::theme::Status;

use crate::ui::confirm::{ConfirmAction, ConfirmDialog, ConfirmEvent, ConfirmRequest};
use crate::ui::shell::AppShell;
use crate::ui::sidebar::SidebarAction;
use crate::ui::sidebar_menus::KeptAsk;

/// The tab a host's file browser opens on, when one can be reused: a tab whose SSH
/// transport is already ready first, then one still connecting, the tab in front before
/// the others (`openManagedHostSftp`).
fn reusable_sftp_tab(
    tabs: &[TerminalTab],
    active_id: Option<&str>,
    host: &ManagedHost,
) -> Option<String> {
    let same_host = |tab: &TerminalTab| match (&tab.profile, host) {
        (Some(muxus_app::model::SessionProfile::Ssh(profile)), ManagedHost::Ssh(entry)) => {
            profile.profile_id.is_none() && profile.target == entry.alias
        }
        (Some(muxus_app::model::SessionProfile::Ssh(profile)), ManagedHost::Profile(entry)) => {
            profile.profile_id.as_deref() == Some(entry.id.as_str())
        }
        _ => false,
    };
    let matching: Vec<&TerminalTab> = tabs
        .iter()
        .filter(|tab| {
            same_host(tab)
                && matches!(tab.status, TabStatus::Connecting | TabStatus::Connected)
                && tab.sftp_available != Some(false)
        })
        .collect();
    let in_front = |tab: &TerminalTab| Some(tab.id.as_str()) == active_id;
    matching
        .iter()
        .find(|tab| in_front(tab) && tab.conn_id.is_some())
        .or_else(|| matching.iter().find(|tab| tab.conn_id.is_some()))
        .or_else(|| matching.iter().find(|tab| in_front(tab)))
        .or_else(|| matching.first())
        .map(|tab| tab.id.clone())
}

/// What the window says to what a host's menu asks of the server that keeps its sessions:
/// reading those sessions and attaching to them has not reached the window yet. `host` is
/// the name of the host the row stands for; this computer's row has none.
fn kept_ask_unavailable(ask: KeptAsk, host: Option<&str>) -> String {
    let host = host.unwrap_or("this computer");
    match ask {
        KeptAsk::Connect(server) => format!(
            "Connecting to {host} in a {} session is not available yet.",
            server_name(server)
        ),
        KeptAsk::NewSession(server) => format!(
            "Starting a {} session on {host} is not available yet.",
            server_name(server)
        ),
        KeptAsk::Look => format!("Looking for tmux sessions on {host} is not available yet."),
        KeptAsk::StopConnecting | KeptAsk::Read | KeptAsk::Refresh => {
            format!("Reading the tmux sessions of {host} is not available yet.")
        }
        KeptAsk::Monitor(_) => {
            format!("Monitoring tmux on {host} in the background is not available yet.")
        }
        KeptAsk::Hide(_) => {
            format!("Hiding and showing the tmux sessions of {host} is not available yet.")
        }
    }
}

impl AppShell {
    /// Every host the sidebar lists, in both catalogs.
    pub fn all_managed_hosts(&self) -> Vec<ManagedHost> {
        self.catalog
            .ssh
            .hosts
            .iter()
            .cloned()
            .map(ManagedHost::ssh)
            .chain(
                self.catalog
                    .profiles
                    .iter()
                    .cloned()
                    .map(ManagedHost::profile),
            )
            .collect()
    }

    /// The hosts of the lists with these keys, in their order: saved ones and WSL
    /// distributions (`hostsByKeys`).
    fn hosts_by_keys(&self, keys: &[String], cx: &App) -> Vec<ManagedHost> {
        let all = self.listed_hosts(cx);
        keys.iter()
            .filter_map(|key| all.iter().find(|host| &host.key() == key).cloned())
            .collect()
    }

    /// `setHostEditor`: the host editor over this window.
    pub fn open_host_editor(
        &mut self,
        target: HostEditorTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            self.show_toast(Status::Info, "Hosts need the Muxus backend.", cx);
            return;
        };
        let editor = open_host_editor(window, cx, backend, target);
        // The browsers of this computer a web page can open in, for what the editor says.
        self.tell_web_browsers(&editor, cx);
        self.mount_overlay(
            "host-editor",
            editor,
            window,
            cx,
            |this, _, event: &HostEditorEvent, window, cx| match event {
                HostEditorEvent::Close => this.close_overlay("host-editor", window, cx),
                HostEditorEvent::Deleted => {
                    this.load_catalog(cx);
                    this.close_overlay("host-editor", window, cx);
                }
                HostEditorEvent::Saved { connect } => {
                    this.load_catalog(cx);
                    this.close_overlay("host-editor", window, cx);
                    let now = Instant::now();
                    match connect {
                        Some(ConnectTarget::Alias(alias)) => {
                            connect_target(
                                &mut this.tabs,
                                &mut this.launch_guard,
                                alias,
                                alias,
                                None,
                                now,
                            );
                        }
                        Some(ConnectTarget::SavedHost(profile)) => {
                            this.connect_host(&ManagedHost::profile((**profile).clone()), None, cx);
                        }
                        None => {}
                    }
                    this.tabs_changed(cx);
                }
                HostEditorEvent::Toast { status, message } => {
                    this.show_toast(*status, message.clone(), cx)
                }
            },
        );
    }

    /// `editHosts`: one host opens its own editor; several open the bulk editor. A WSL
    /// distribution has no record to edit.
    fn edit_hosts(&mut self, hosts: Vec<ManagedHost>, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = hosts.len();
        let hosts: Vec<ManagedHost> = hosts.into_iter().filter(ManagedHost::is_saved).collect();
        if hosts.is_empty() && chosen > 0 {
            self.show_toast(Status::Info, services::WSL_NO_SETTINGS, cx);
            return;
        }
        match hosts.as_slice() {
            [] => {}
            [host] => self.open_host_editor(HostEditorTarget::Edit(host.clone()), window, cx),
            _ => {
                let Some(backend) = self.data.backend() else {
                    return;
                };
                let keys = hosts.iter().map(ManagedHost::key).collect();
                let dialog = open_bulk_edit(window, cx, backend, keys);
                self.mount_overlay(
                    "bulk-edit",
                    dialog,
                    window,
                    cx,
                    |this, _, event: &BulkEditEvent, window, cx| match event {
                        BulkEditEvent::Close => {
                            this.load_catalog(cx);
                            this.close_overlay("bulk-edit", window, cx);
                        }
                        BulkEditEvent::Toast { status, message } => {
                            this.load_catalog(cx);
                            this.show_toast(*status, message.clone(), cx);
                        }
                    },
                );
            }
        }
    }

    fn open_folder_dialog(
        &mut self,
        state: FolderDialogState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let prefs = self.sidebar.read(cx).folders.clone();
        let wsl_hosts = self.sidebar.read(cx).wsl_listing().hosts.clone();
        let dialog = open_folder_dialog(window, cx, backend, state, prefs);
        // A folder holds the WSL distributions like the saved hosts.
        dialog.update(cx, |dialog, cx| dialog.set_wsl_hosts(wsl_hosts, cx));
        self.mount_overlay(
            "folder-dialog",
            dialog,
            window,
            cx,
            |this, _, event: &FolderDialogEvent, window, cx| match event {
                FolderDialogEvent::Close => this.close_overlay("folder-dialog", window, cx),
                FolderDialogEvent::Submitted { prefs, toast, wsl } => {
                    // Where a distribution is filed is a preference of this computer.
                    this.place_wsl_hosts(wsl, cx);
                    let changes = prefs.clone();
                    this.sidebar.update(cx, |sidebar, cx| {
                        for change in &changes {
                            change.apply(&mut sidebar.folders);
                        }
                        sidebar.rebuild();
                        cx.notify();
                    });
                    this.load_catalog(cx);
                    if let Some(toast) = toast {
                        this.show_toast(Status::Success, toast.clone(), cx);
                    }
                    this.close_overlay("folder-dialog", window, cx);
                }
                FolderDialogEvent::Toast { status, message } => {
                    this.show_toast(*status, message.clone(), cx)
                }
            },
        );
    }

    /// `setLaunchTarget`: start a folder's hosts in a chosen layout.
    fn open_launch_group(
        &mut self,
        label: String,
        hosts: Vec<ManagedHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live = self
            .tabs
            .tabs
            .iter()
            .any(|tab| tab.status == TabStatus::Connected);
        let dialog = open_launch_group(window, cx, LaunchTarget { label, hosts }, live);
        self.mount_overlay(
            "launch-group",
            dialog,
            window,
            cx,
            |this, _, event: &LaunchGroupEvent, window, cx| match event {
                LaunchGroupEvent::Close => this.close_overlay("launch-group", window, cx),
                LaunchGroupEvent::Launch {
                    hosts,
                    layout,
                    label,
                } => {
                    // A page set to open in the browser opens there, next to the tabs; only
                    // the rest replaces the tabs, so a group of such pages alone leaves them
                    // untouched.
                    let rest = this.open_browser_pages_of(hosts, cx);
                    let entries: Vec<_> = rest.iter().filter_map(session_set_entry).collect();
                    let started = if entries.is_empty() {
                        Vec::new()
                    } else {
                        let started = this.tabs.launch_set(&entries, *layout);
                        this.clear_multi_exec_groups(cx);
                        started
                    };
                    this.close_overlay("launch-group", window, cx);
                    if !started.is_empty() {
                        this.show_toast(
                            Status::Info,
                            launch_toast(started.len(), label, *layout),
                            cx,
                        );
                    }
                    this.tabs_changed(cx);
                }
            },
        );
    }

    /// Write one sibling order (`reorder.mutate`): both catalogs must be complete.
    fn commit_order(&mut self, keys: Vec<String>, cx: &mut Context<Self>) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let hosts = self.hosts_by_keys(&keys, cx);
        // The distributions among them take their places with the preferences; the server
        // numbers the saved ones, and is asked only when there are any.
        let saved = self.order_wsl_hosts(&hosts, cx);
        if saved.is_empty() {
            return;
        }
        let request = HostOrderRequest { hosts: saved };
        self.sidebar_writing(true, cx);
        cx.spawn(async move |this, cx| {
            let result = backend.put_host_order(request).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar_writing(false, cx);
                match result {
                    Ok(()) => this.load_catalog(cx),
                    Err(error) => this.show_toast(
                        Status::Error,
                        format!("Could not save the host order: {}", error.message),
                        cx,
                    ),
                }
            });
        })
        .detach();
    }

    /// Reordering waits while an order or folder write is on its way.
    fn sidebar_writing(&mut self, writing: bool, cx: &mut Context<Self>) {
        self.sidebar
            .update(cx, |sidebar, cx| sidebar.set_writing(writing, cx));
    }

    /// Reorder a host among its siblings (folders are always alphabetical).
    fn move_host_by_key(&mut self, key: &str, delta: isize, cx: &mut Context<Self>) {
        let order = {
            let sidebar = self.sidebar.read(cx);
            if !sidebar.reorder_enabled() {
                return;
            }
            let tree = &sidebar.tree;
            all_containers(tree).into_iter().find_map(|container| {
                let mut keys = sibling_host_keys(tree, container);
                let from = keys.iter().position(|candidate| candidate == key)?;
                let to = from as isize + delta;
                if to < 0 || to as usize >= keys.len() {
                    return Some(None);
                }
                keys.swap(from, to as usize);
                Some(Some(keys))
            })
        };
        if let Some(Some(keys)) = order {
            self.commit_order(keys, cx);
        }
    }

    fn request_delete_hosts(
        &mut self,
        hosts: Vec<ManagedHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A WSL distribution is installed, not saved.
        let chosen = hosts.len();
        let hosts: Vec<ManagedHost> = hosts.into_iter().filter(ManagedHost::is_saved).collect();
        if hosts.is_empty() && chosen > 0 {
            self.show_toast(Status::Info, services::WSL_NOT_SAVED, cx);
            return;
        }
        let (title, description, confirm_label) = match hosts.as_slice() {
            [] => return,
            [host] => {
                let (title, description) = delete_question(host);
                (title, description, "Delete".to_string())
            }
            _ => delete_hosts_question(&hosts),
        };
        self.open_confirm(
            ConfirmRequest {
                title,
                description: Some(description),
                confirm_label,
                destructive: true,
                checkbox: None,
                action: ConfirmAction::DeleteHosts(hosts.iter().map(ManagedHost::key).collect()),
            },
            window,
            cx,
        );
    }

    /// The confirmed delete of hosts (one by one, as `useDeleteManagedHosts` does).
    pub fn delete_hosts_now(&mut self, keys: &[String], cx: &mut Context<Self>) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let hosts = self.hosts_by_keys(keys, cx);
        let several = hosts.len() > 1;
        cx.spawn(async move |this, cx| {
            let mut failed = Vec::new();
            for host in &hosts {
                if let Err(message) = services::delete_host(&backend, host).await {
                    failed.push(message);
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.load_catalog(cx);
                if several {
                    this.sidebar.update(cx, |sidebar, cx| {
                        sidebar.selection.clear();
                        cx.notify();
                    });
                }
                if let Some(message) = failed.first() {
                    this.show_toast(Status::Error, message.clone(), cx);
                }
            });
        })
        .detach();
    }

    fn request_delete_folder(
        &mut self,
        key: String,
        path: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let moves = delete_folder_plan(&self.listed_hosts(cx), &path).len();
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let has_credentials = backend.folder_settings().await.ok().map(|settings| {
                settings.folders.iter().any(|folder| {
                    is_same_path(&folder.path, &path) || is_descendant_path(&folder.path, &path)
                })
            });
            let (title, description) =
                delete_folder_question(&label, &path, moves, has_credentials);
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.open_confirm(
                        ConfirmRequest {
                            title,
                            description: Some(description),
                            confirm_label: "Delete folder".into(),
                            destructive: true,
                            checkbox: None,
                            action: ConfirmAction::DeleteFolder { key, path, label },
                        },
                        window,
                        cx,
                    )
                });
            });
        })
        .detach();
    }

    /// The confirmed folder delete: its hosts move up, its style and shared credentials go.
    pub fn delete_folder_now(
        &mut self,
        key: &str,
        path: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let moves = delete_folder_plan(&self.listed_hosts(cx), path);
        let moves = self.file_wsl_hosts(moves, cx);
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.folders.remove_empty_folder(path);
            sidebar.folders.set_folder_style(key, None);
            sidebar.rebuild();
            cx.notify();
        });
        let (path, label) = (path.to_string(), label.to_string());
        let writing = !moves.is_empty();
        if writing {
            self.sidebar_writing(true, cx);
        }
        cx.spawn(async move |this, cx| {
            if writing {
                let (_, failed) = services::apply_folder_moves(&backend, &moves).await;
                let _ = this.update(cx, |this, cx| {
                    this.sidebar_writing(false, cx);
                    if failed > 0 {
                        this.show_toast(
                            Status::Error,
                            format!("Some hosts could not leave “{label}”."),
                            cx,
                        )
                    }
                });
            }
            // Idempotent, and must not depend on folder settings having loaded.
            let _ = backend.delete_folder_settings(&path).await;
            let _ = this.update(cx, |this, cx| this.load_catalog(cx));
        })
        .detach();
    }

    /// `moveHosts`: pick a folder for hosts, starting from the one they share.
    fn move_hosts(&mut self, hosts: Vec<ManagedHost>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = hosts.first() else {
            return;
        };
        let group = |host: &ManagedHost| host.group().unwrap_or("").to_string();
        let path = group(first);
        let shared = hosts.iter().all(|host| is_same_path(&group(host), &path));
        self.open_folder_dialog(
            FolderDialogState::MoveHosts {
                host_keys: hosts.iter().map(ManagedHost::key).collect(),
                host_name: (hosts.len() == 1)
                    .then(|| muxus_app::hosts::managed::managed_host_display_name(first).into()),
                current_path: if shared { path } else { String::new() },
            },
            window,
            cx,
        );
    }

    /// `openManagedHostSftp`: the file browser on a usable tab for this host, dialling a
    /// session only when there is nothing to reuse.
    fn open_host_sftp(&mut self, host: &ManagedHost, cx: &mut Context<Self>) {
        if !muxus_app::hosts::managed::managed_host_supports_sftp(host) {
            return;
        }
        let reusable = reusable_sftp_tab(&self.tabs.tabs, self.tabs.active_id.as_deref(), host);
        // The files are browsed over an ordinary session's connection.
        let id = reusable.unwrap_or_else(|| {
            connect_managed_host(
                &mut self.tabs,
                &mut self.launch_guard,
                host,
                None,
                Instant::now(),
            )
        });
        self.tabs.activate(&id);
        self.show_file_browser(&id, cx);
        self.tabs_changed(cx);
    }

    /// `openManagedHosts`: open several hosts, each in a tab of its own, with the first of
    /// them in front. So many that have no tab yet are only opened after a question.
    fn open_hosts(&mut self, hosts: Vec<ManagedHost>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = open_hosts_question(&self.tabs, &hosts, &tab_host_key) else {
            self.open_hosts_now(&hosts, window, cx);
            return;
        };
        // The window's own confirmations (`ConfirmAction`) have no answer for this question,
        // so its dialog is mounted like a feature's and answers here; nothing reads the
        // `action` it is given.
        let dialog = cx.new(|cx| {
            ConfirmDialog::new(
                ConfirmRequest {
                    title: question.title,
                    description: Some(question.description),
                    confirm_label: question.confirm_label,
                    destructive: question.destructive,
                    checkbox: None,
                    action: ConfirmAction::CloseTabs(Vec::new()),
                },
                window,
                cx,
            )
        });
        self.mount_overlay(
            "open-hosts",
            dialog,
            window,
            cx,
            move |this, _, event: &ConfirmEvent, window, cx| {
                this.close_overlay("open-hosts", window, cx);
                if matches!(event, ConfirmEvent::Confirmed { .. }) {
                    this.open_hosts_now(&hosts, window, cx);
                }
            },
        );
    }

    /// `openManagedHosts`, once it was confirmed. A host with a tab keeps to it, and one
    /// whose session ended connects there again.
    fn open_hosts_now(
        &mut self,
        hosts: &[ManagedHost],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = open_managed_hosts(
            &mut self.tabs,
            &mut self.launch_guard,
            hosts,
            &tab_host_key,
            Instant::now(),
        );
        // A page that opens in the browser has no tab: it goes there now.
        self.pages_without_tab_to_browser(hosts, cx);
        if let Some(first) = first {
            self.focus_terminal(&first, window, cx);
        }
        self.tabs_changed(cx);
    }

    /// A saved page from its host's menu: handed to a browser of this computer, with the
    /// page's proxy when it goes through a gateway ("Open in Chrome", `openWebHostInBrowser`),
    /// or given a tab whatever it says about browsers ("Open in tab",
    /// `connectSavedHost` with `inTab`).
    fn open_page(&mut self, host: &ManagedHost, in_browser: bool, cx: &mut Context<Self>) {
        let ManagedHost::Profile(entry) = host else {
            return;
        };
        if web_page(entry).is_none() {
            return;
        }
        if in_browser {
            self.open_web_host_in_browser(entry, cx);
        } else {
            self.connect_host_in_tab(host, None, cx);
            self.tabs_changed(cx);
        }
    }

    /// Carry out a sidebar menu action.
    pub fn on_sidebar_action(
        &mut self,
        action: &SidebarAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action.clone() {
            // A web page gets a tab in the new window whatever it says about browsers, or a
            // browser where this build shows no pages in tabs.
            SidebarAction::OpenInNewWindow(host) => {
                if self.open_page_in_new_window(&host, cx).is_none() {
                    crate::ui::open_main_window(
                        crate::ui::MainWindowLaunch::Host(Box::new(host)),
                        cx,
                    )
                }
            }
            SidebarAction::OpenSftp(host) => self.open_host_sftp(&host, cx),
            SidebarAction::OpenHosts(hosts) => self.open_hosts(hosts, window, cx),
            // Connecting does not start a session tmux keeps yet, so the ordinary session
            // the row asks for is what connecting gives.
            SidebarAction::ConnectPlain(host) => {
                self.connect_host(&host, None, cx);
            }
            SidebarAction::OpenPage { host, in_browser } => self.open_page(&host, in_browser, cx),
            SidebarAction::KeptSessions { key, ask } => {
                let hosts = self.all_managed_hosts();
                let host = hosts
                    .iter()
                    .find(|host| host.key() == key)
                    .map(ManagedHost::display_name);
                self.show_toast(Status::Info, kept_ask_unavailable(ask, host), cx)
            }
            // Start a distribution and keep it running, or stop it after asking
            // (`ui::sidebar_shells`).
            SidebarAction::Wsl { name, start } => self.wsl_action(&name, start, window, cx),
            SidebarAction::ReadWsl => self.read_wsl_distributions(cx),
            // The bar above the hosts and the rows beneath them (`ui::sidebar_feed`).
            action @ (SidebarAction::SetHostView(_)
            | SidebarAction::SetHostGrouping(_)
            | SidebarAction::OpenHostsTab
            | SidebarAction::OpenSession(_)
            | SidebarAction::CloseSession(_)
            | SidebarAction::CloseTabs(_)
            | SidebarAction::MoveSession { .. }
            | SidebarAction::FoldSessions { .. }
            | SidebarAction::ImportHosts
            | SidebarAction::OpenTypedHost { .. }) => {
                self.on_hosts_panel_action(action, window, cx)
            }
            SidebarAction::MoveHost { key, delta } => self.move_host_by_key(&key, delta, cx),
            SidebarAction::MoveHosts(hosts) => self.move_hosts(hosts, window, cx),
            SidebarAction::Organize(host) => {
                let Some(backend) = self.data.backend() else {
                    return;
                };
                let dialog = open_organize(window, cx, backend, host);
                self.mount_overlay(
                    "organize",
                    dialog,
                    window,
                    cx,
                    |this, _, event: &OrganizeEvent, window, cx| match event {
                        OrganizeEvent::Close => this.close_overlay("organize", window, cx),
                        OrganizeEvent::Saved => {
                            this.load_catalog(cx);
                            this.close_overlay("organize", window, cx);
                        }
                        OrganizeEvent::Toast { status, message } => {
                            this.show_toast(*status, message.clone(), cx)
                        }
                    },
                );
            }
            SidebarAction::EditHosts(hosts) => self.edit_hosts(hosts, window, cx),
            SidebarAction::Duplicate(host) => {
                self.open_host_editor(HostEditorTarget::Duplicate(host), window, cx)
            }
            SidebarAction::NewHost(new) => {
                self.open_host_editor(HostEditorTarget::New(new), window, cx)
            }
            SidebarAction::DeleteHosts(hosts) => self.request_delete_hosts(hosts, window, cx),
            SidebarAction::LaunchHosts { label, hosts } => {
                if !hosts.is_empty() {
                    self.open_launch_group(label, hosts, window, cx)
                }
            }
            SidebarAction::RunScript { hosts, what } => {
                self.open_scripts_for(&hosts, &what, window, cx)
            }
            SidebarAction::SortHosts(hosts) => {
                if self.sidebar.read(cx).reorder_enabled() && hosts.len() > 1 {
                    let keys = alphabetize_managed_hosts(&hosts)
                        .iter()
                        .map(ManagedHost::key)
                        .collect();
                    self.commit_order(keys, cx);
                }
            }
            SidebarAction::DropHosts(drop) => {
                self.drop_hosts(drop.host_keys, drop.path, drop.order, cx)
            }
            SidebarAction::DropFolder(drop) => self.drop_folder(drop, cx),
            SidebarAction::NewFolder { parent } => self.open_folder_dialog(
                FolderDialogState::New {
                    parent_path: parent,
                },
                window,
                cx,
            ),
            SidebarAction::EditFolder { path } => {
                self.open_folder_dialog(FolderDialogState::Edit { path }, window, cx)
            }
            SidebarAction::DeleteFolder { key, path, label } => {
                self.request_delete_folder(key, path, label, window, cx)
            }
            SidebarAction::FollowLink { source } => {
                self.open_shared_sessions_link(source, window, cx)
            }
            SidebarAction::RefreshLink(id) => self.refresh_shared_sessions(&id, cx),
            SidebarAction::StopFollowing(id) => {
                self.stop_following_shared_sessions(&id, window, cx)
            }
            SidebarAction::ShareFolder { path } => self.open_share_folder(path, window, cx),
            SidebarAction::LocalShellSettings { item } => self.open_settings(
                Some(SettingsTarget {
                    section: SettingsSection::LocalShells,
                    item,
                }),
                cx,
            ),
            SidebarAction::SaveWslProfile(profile) => self.save_wsl_shell_profile(&profile, cx),
            SidebarAction::Environments(request) => self.on_environments_request(request, cx),
        }
    }

    /// Hosts dropped into a folder: change the folder of every host that moved, then write
    /// their order (`dropHosts`).
    pub fn drop_hosts(
        &mut self,
        host_keys: Vec<String>,
        path: Option<String>,
        order: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let moves = match &path {
            Some(path) => move_hosts_plan(&self.hosts_by_keys(&host_keys, cx), path),
            None => Vec::new(),
        };
        let moves = self.file_wsl_hosts(moves, cx);
        if moves.is_empty() {
            self.commit_order(order, cx);
            return;
        }
        let Some(backend) = self.data.backend() else {
            return;
        };
        self.sidebar_writing(true, cx);
        cx.spawn(async move |this, cx| {
            let (_, failed) = services::apply_folder_moves(&backend, &moves).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar_writing(false, cx);
                this.load_catalog(cx);
                // Order is only meaningful once the hosts actually belong to the folder.
                if failed == 0 {
                    this.commit_order(order, cx);
                }
            });
        })
        .detach();
    }

    /// A folder dragged elsewhere (`dropFolder`): its key changes with its path, so its
    /// colour, collapse state and sibling order move first; then its hosts and shared
    /// credentials follow.
    pub fn drop_folder(
        &mut self,
        drop: crate::ui::sidebar_dnd::FolderDrop,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.data.backend() else {
            return;
        };
        let moves = if drop.from != drop.to {
            muxus_app::sidebar::folder_mutations::folder_rewrite_plan(
                &self.listed_hosts(cx),
                &drop.from,
                &drop.to,
            )
        } else {
            Vec::new()
        };
        // Whether the folder stays one is settled with every host in it; then the
        // distributions among them are filed with the preferences.
        let emptied = moves.is_empty();
        let moves = self.file_wsl_hosts(moves, cx);
        let (from, to) = (drop.from.clone(), drop.to.clone());
        self.sidebar.update(cx, |sidebar, cx| {
            if from != to {
                sidebar.folders.rename_folder_prefs(&from, &to);
                if emptied {
                    sidebar.folders.add_empty_folder(&to);
                }
                sidebar.folders.remove_empty_folder(&from);
            }
            if let Some((parent, keys)) = &drop.placement {
                sidebar.folders.set_folder_order(parent, keys);
            }
            sidebar.rebuild();
            cx.notify();
        });
        if from == to {
            return;
        }
        self.sidebar_writing(true, cx);
        cx.spawn(async move |this, cx| {
            if !moves.is_empty() {
                services::apply_folder_moves(&backend, &moves).await;
            }
            // Idempotent: credentials must never be stranded on the old path.
            let _ = backend.move_folder_settings(&from, &to).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar_writing(false, cx);
                this.load_catalog(cx)
            });
        })
        .detach();
    }

    /// A blank tab's "Add host" card or the sidebar's add button.
    pub fn add_host(
        &mut self,
        prefill: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_host_editor(
            HostEditorTarget::New(NewHost {
                prefill_target: prefill.filter(|text| !text.trim().is_empty()),
                ..NewHost::default()
            }),
            window,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use muxus_app::model::{ResolvedHostSettings, SshHostEntry, local_profile, ssh_profile};

    use super::*;

    // tests/unit/client/tabs.test.ts, "host SFTP action": the tab the file browser opens
    // on. What the window does around it (the tab and the file browser in front, a hidden
    // sidebar brought back) takes the assembled window.

    fn router() -> ManagedHost {
        ManagedHost::ssh(SshHostEntry {
            alias: "router".into(),
            aliases: vec!["router".into()],
            file: "/home/test/.ssh/config".into(),
            resolved: ResolvedHostSettings {
                hostname: "router.example.test".into(),
                port: 22,
                ..Default::default()
            },
            metadata: None,
            description: None,
            options: Default::default(),
        })
    }

    fn connected(id: &str, target: &str, conn_id: Option<&str>) -> TerminalTab {
        let mut tab = TerminalTab::fresh(id, "pane", target, Some(ssh_profile(target)));
        tab.status = TabStatus::Connected;
        tab.conn_id = conn_id.map(Into::into);
        tab.sftp_available = Some(true);
        tab
    }

    #[test]
    fn connects_when_no_tab_of_the_host_can_be_reused() {
        assert_eq!(reusable_sftp_tab(&[], None, &router()), None);
        // A shell of this computer and a session to another host are no tabs of it, and
        // neither is one that ended or one that said it has no SFTP.
        let local = TerminalTab::fresh("local", "pane", "Local", Some(local_profile()));
        let other = connected("other", "switch", Some("connection-1"));
        let mut ended = connected("ended", "router", Some("connection-2"));
        ended.status = TabStatus::Closed;
        let mut without = connected("without", "router", Some("connection-3"));
        without.sftp_available = Some(false);
        assert_eq!(
            reusable_sftp_tab(&[local, other, ended, without], Some("local"), &router()),
            None
        );
    }

    #[test]
    fn reuses_an_existing_suitable_connection() {
        let existing = connected("existing", "router", Some("connection-1"));
        let local = TerminalTab::fresh("local", "pane", "Local", Some(local_profile()));
        assert_eq!(
            reusable_sftp_tab(&[existing, local], Some("local"), &router()),
            Some("existing".to_owned())
        );
    }

    /// Not in the TypeScript tests: a transport that is ready comes before one still
    /// connecting, and the tab in front before the others.
    #[test]
    fn prefers_a_ready_transport_then_the_tab_in_front() {
        let connecting =
            TerminalTab::fresh("connecting", "pane", "router", Some(ssh_profile("router")));
        let ready = connected("ready", "router", Some("connection-1"));
        let front = connected("front", "router", Some("connection-2"));
        let tabs = [connecting, ready, front];
        assert_eq!(
            reusable_sftp_tab(&tabs, Some("front"), &router()),
            Some("front".to_owned())
        );
        assert_eq!(
            reusable_sftp_tab(&tabs, Some("connecting"), &router()),
            Some("ready".to_owned())
        );
        // With no transport ready anywhere, the tab in front is the one to wait for.
        let waiting = [
            TerminalTab::fresh("first", "pane", "router", Some(ssh_profile("router"))),
            TerminalTab::fresh("second", "pane", "router", Some(ssh_profile("router"))),
        ];
        assert_eq!(
            reusable_sftp_tab(&waiting, Some("second"), &router()),
            Some("second".to_owned())
        );
        assert_eq!(
            reusable_sftp_tab(&waiting, None, &router()),
            Some("first".to_owned())
        );
    }
}
