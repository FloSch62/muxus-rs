//! The file browser and remote editors in the window (`AppShell.tsx`, `Sidebar.tsx`,
//! `file-browser.ts`): the browser in the sidebar, open files above their terminal, the
//! SFTP window, and files dropped on terminals.

use std::collections::HashMap;

use muxus_app::features::sftp::docked::{DockedEvent, DockedFileBrowser, DockedTab};
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::panel::SftpPanelEvent;
use muxus_app::features::sftp::placement::{self, BrowserTabFacts, FileBrowserPlacement};
use muxus_app::features::sftp::terminal_drop::{
    TerminalDropTab, drop_intent, handle_terminal_drop, terminal_drop_overlay,
    terminal_upload_corner,
};
use muxus_app::features::sftp::window::{SftpWindowLaunch, open_sftp_window};
use muxus_app::keymap::bindings::KeybindingOverrides;
use muxus_app::keymap::hints::chord_label;
use muxus_app::model::SessionProfile;
use muxus_app::state::tabs::{TabPatch, TabStatus, TerminalTab, tab_lost_connection};
use muxus_term::drop_paths::{DroppedPathStyle, ShellQuoting};
use muxus_term::file_drop::DropSessionStatus;
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, Context, Entity, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, Styled, Subscription, Window, div,
};
use muxus_ui::theme::ActiveTheme;

use crate::ui::paste_progress::paste_progress_overlay;
use crate::ui::shell::AppShell;

/// The window's file browsers and editors.
#[derive(Default)]
pub struct SftpState {
    /// Each tab's open files.
    editors: HashMap<String, (Entity<RemoteEditorWorkspace>, Subscription)>,
    /// The browser in the sidebar.
    docked: Option<(Entity<DockedFileBrowser>, Subscription)>,
}

fn status_name(status: TabStatus) -> &'static str {
    match status {
        TabStatus::Connecting => "connecting",
        TabStatus::Connected => "connected",
        TabStatus::Interrupted => "interrupted",
        TabStatus::Closed => "closed",
        TabStatus::Idle => "idle",
    }
}

fn facts(tab: &TerminalTab) -> BrowserTabFacts {
    BrowserTabFacts {
        profile_kind: tab
            .profile
            .as_ref()
            .map(|profile| muxus_app::model::wire_name(&profile.kind())),
        status: status_name(tab.status).into(),
        sftp_available: tab.sftp_available,
        system_open_ssh: tab.system_open_ssh == Some(true),
    }
}

impl AppShell {
    /// `showFileBrowser`: bring the browser on screen for `tab_id`, which it follows once
    /// active.
    pub fn show_file_browser(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tabs.activate(tab_id);
        self.change_sidebar(placement::show_file_browser, cx);
    }

    /// `toggleFileBrowser`.
    pub fn toggle_file_browser(&mut self, cx: &mut Context<Self>) {
        let focus_mode = self.focus_mode;
        self.change_sidebar(
            |views, collapsed| placement::toggle_file_browser(views, collapsed, focus_mode),
            cx,
        );
    }

    /// The sidebar's file browser, once it shows a session.
    #[cfg(test)]
    pub fn docked_file_browser(
        &self,
        cx: &muxus_ui::gpui_kit::App,
    ) -> Option<Entity<muxus_app::features::sftp::panel::SftpPanel>> {
        self.sftp.docked.as_ref()?.0.read(cx).panel()
    }

    /// Whether the browser is on screen.
    pub fn file_browser_shown(&self) -> bool {
        placement::is_file_browser_shown(&FileBrowserPlacement {
            sidebar_collapsed: self.prefs.sidebar_collapsed,
            focus_mode: self.focus_mode,
            sidebar_view: self.sidebar_views.view,
            sidebar_panel_open: self.sidebar_views.panel_open,
        })
    }

    /// `openEditor`: a remote (or local) file above the tab's terminal.
    pub fn open_editor(&mut self, tab_id: &str, path: &str, cx: &mut Context<Self>) {
        self.tabs.open_editor(tab_id, path);
        self.tabs.activate(tab_id);
        self.tabs_changed(cx);
    }

    fn open_sftp_window_for(&mut self, tab_id: &str, path: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let Some(conn_id) = tab.conn_id.clone() else {
            return;
        };
        open_sftp_window(
            SftpWindowLaunch {
                conn_id,
                title: tab.title.clone(),
                path,
            },
            cx,
        );
    }

    fn on_panel_event(&mut self, tab_id: &str, event: &SftpPanelEvent, cx: &mut Context<Self>) {
        match event {
            SftpPanelEvent::OpenFile(path) => {
                // The file opens in the session's tab, which the files would cover.
                self.set_files_full(false, cx);
                self.open_editor(tab_id, path, cx)
            }
            SftpPanelEvent::FullChange(full) => self.set_files_full(*full, cx),
            SftpPanelEvent::OpenInNewWindow(path) => {
                self.open_sftp_window_for(tab_id, path.clone(), cx)
            }
            SftpPanelEvent::FollowTerminalFolder(follow) => {
                self.tabs.update(
                    tab_id,
                    TabPatch {
                        sftp_follow_terminal: Some(Some(*follow)),
                        ..Default::default()
                    },
                );
                self.tabs_changed(cx);
            }
            SftpPanelEvent::WidthChanged(_) => {}
        }
    }

    /// Bring the file browsers and editors in line with the tabs.
    pub fn sync_sftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.data.backend().is_none() {
            return;
        }
        // Editors: every tab with open files keeps its workspace.
        let chord = chord_label("terminal.toggle-editor", &KeybindingOverrides::default());
        let active_pane = self.tabs.active_pane_id.clone();
        let with_files: HashMap<String, TerminalTab> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| !tab.editor_paths.is_empty() && tab.profile.is_some())
            .map(|tab| (tab.id.clone(), tab.clone()))
            .collect();
        self.sftp
            .editors
            .retain(|tab_id, _| with_files.contains_key(tab_id));
        for (tab_id, tab) in with_files {
            let source = match &tab.profile {
                Some(SessionProfile::Local(_)) => EditorSource::Local,
                _ => EditorSource::Sftp(tab.conn_id.clone()),
            };
            let editor_shown = tab.active_editor_path.is_some() && tab.terminal_shown != Some(true);
            let visible =
                muxus_app::state::workspace_layout::find_pane(&self.tabs.root, &tab.pane_id)
                    .and_then(|pane| pane.active_tab_id.as_deref())
                    == Some(tab.id.as_str());
            let active = visible && tab.pane_id == active_pane && editor_shown;
            if let Some((editor, _)) = self.sftp.editors.get(&tab_id) {
                let editor = editor.clone();
                editor.update(cx, |editor, cx| {
                    if editor.paths() != tab.editor_paths.as_slice()
                        || editor.active_path() != tab.active_editor_path.as_deref()
                    {
                        editor.set_paths(
                            tab.editor_paths.clone(),
                            tab.active_editor_path.clone(),
                            window,
                            cx,
                        );
                    }
                    editor.set_source(source, cx);
                    editor.set_terminal_shown(!editor_shown, window, cx);
                    editor.set_active(active, window, cx);
                });
                continue;
            }
            let mut options = RemoteEditorOptions::new(tab_id.clone(), source);
            options.paths = tab.editor_paths.clone();
            options.active_path = tab.active_editor_path.clone();
            options.active = active;
            options.terminal_shown = !editor_shown;
            options.terminal_entry = true;
            options.terminal_chord = chord.clone();
            let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
            let id = tab_id.clone();
            let subscription =
                cx.subscribe(&editor, move |this, _, event: &RemoteEditorEvent, cx| {
                    match event {
                        RemoteEditorEvent::Activate(path) => this.tabs.activate_editor(&id, path),
                        RemoteEditorEvent::Close(path) => this.tabs.close_editor(&id, path),
                        RemoteEditorEvent::ShowTerminal => {
                            this.tabs.show_terminal(&id);
                        }
                    }
                    this.tabs_changed(cx);
                });
            self.sftp.editors.insert(tab_id, (editor, subscription));
        }

        // The sidebar's browser follows the active tab.
        let shown = self.file_browser_shown();
        let active = self.tabs.active_tab().map(|tab| DockedTab {
            tab_id: tab.id.clone(),
            conn_id: tab.conn_id.clone(),
            facts: facts(tab),
            title: tab.title.clone(),
            terminal_cwd: tab.terminal_cwd.clone(),
            follow_terminal_folder: tab.sftp_follow_terminal != Some(false)
                && tab.system_open_ssh != Some(true),
            lost_connection: tab_lost_connection(&self.tabs.tabs, &tab.id),
        });
        let docked = match &self.sftp.docked {
            Some((docked, _)) => docked.clone(),
            None => {
                let docked = cx.new(|_| DockedFileBrowser::new(shown));
                let subscription = cx.subscribe(&docked, |this, _, event: &DockedEvent, cx| {
                    let tab_id = event.tab_id.clone();
                    this.on_panel_event(&tab_id, &event.event, cx)
                });
                self.sftp.docked = Some((docked.clone(), subscription));
                docked
            }
        };
        let full = self.files_full;
        let available = docked.update(cx, |docked, cx| {
            docked.set_shown(shown, window, cx);
            docked.set_active_tab(active, window, cx);
            docked.set_full(full, cx);
            docked.available()
        });
        // A tab without files has nothing to fill the window with, and its placeholder
        // would only hide the tab that is in front.
        if full && !available {
            self.files_full = false;
        }
    }

    /// A terminal tab's body: its open files above the terminal (the editors' strip stays
    /// while the terminal is in front).
    pub fn render_session_body(
        &mut self,
        tab: &TerminalTab,
        terminal: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editor_shown = tab.active_editor_path.is_some() && tab.terminal_shown != Some(true);
        let mut column = div().flex_1().min_w_0().h_full().flex().flex_col();
        if let Some((editor, _)) = self.sftp.editors.get(&tab.id) {
            column = column.child(
                div()
                    .when_flex(editor_shown)
                    .min_h_0()
                    .child(editor.clone()),
            );
        }
        let group = format!("terminal-drop-{}", tab.id);
        let drop_tab = drop_tab(tab, &self.prefs.local_shell);
        let drop_tab_id = tab.id.clone();
        let intent = drop_intent(&drop_tab, false);
        let theme = *cx.theme();
        let paste_progress = self
            .paste_progress(&tab.id)
            .map(|progress| paste_progress_overlay(&tab.id, progress, &theme, cx));
        let terminal_box = div()
            .id(gpui_id(&group))
            .group(group.clone())
            .relative()
            .flex_1()
            .min_h_0()
            .when_hidden(editor_shown)
            .child(terminal)
            .children(paste_progress)
            .children(terminal_drop_overlay(group.clone(), &intent, cx))
            .children(
                tab.conn_id
                    .as_deref()
                    .and_then(|conn| terminal_upload_corner(conn, cx)),
            )
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, window, cx| {
                // Typed paths go in like a paste; uploads run on their own. Without the
                // backend (the documentation scenes) there is nothing to drop into.
                if this.data.backend().is_none() {
                    return;
                }
                let mut typed = None;
                handle_terminal_drop(
                    paths,
                    &drop_tab,
                    |text, _, _| typed = Some(text),
                    window,
                    cx,
                );
                if let Some(text) = typed {
                    this.paste_text(&drop_tab_id, &text, cx);
                }
            }));
        column = column.child(terminal_box);
        div().size_full().flex().child(column).into_any_element()
    }

    /// The sidebar's file browser, once the window has a backend.
    pub fn sidebar_file_browser(&self) -> Option<AnyElement> {
        self.sftp
            .docked
            .as_ref()
            .map(|(browser, _)| browser.clone().into_any_element())
    }
}

fn gpui_id(name: &str) -> muxus_ui::gpui_kit::ElementId {
    muxus_ui::gpui_kit::ElementId::Name(name.to_string().into())
}

/// What the drop rules read of a tab.
fn drop_tab(tab: &TerminalTab, local_shell: &str) -> TerminalDropTab {
    let profile_kind = tab
        .profile
        .as_ref()
        .map(|profile| muxus_app::model::wire_name(&profile.kind()))
        .unwrap_or_default();
    let status = match tab.status {
        TabStatus::Connected => DropSessionStatus::Connected,
        TabStatus::Interrupted => DropSessionStatus::Interrupted,
        TabStatus::Connecting | TabStatus::Idle => DropSessionStatus::Connecting,
        TabStatus::Closed => DropSessionStatus::Closed,
    };
    let path_style = match &tab.profile {
        Some(SessionProfile::Local(profile)) => {
            let args: Vec<&str> = profile.args.iter().flatten().map(String::as_str).collect();
            let default_shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            muxus_term::drop_paths::local_shell_path_style(
                profile
                    .shell
                    .as_deref()
                    .or(Some(local_shell).filter(|s| *s != "auto")),
                &args,
                &default_shell,
                std::env::consts::OS,
            )
        }
        _ => DroppedPathStyle::new(ShellQuoting::Posix),
    };
    TerminalDropTab {
        profile_kind,
        status,
        conn_id: tab.conn_id.clone(),
        sftp_available: tab.sftp_available,
        cwd: tab.terminal_cwd.clone(),
        title: tab.title.clone(),
        path_style,
    }
}

/// Small layout helpers for the views above.
trait LayoutExt: Styled + Sized {
    fn when_flex(self, grow: bool) -> Self {
        if grow {
            self.flex_1()
        } else {
            self.flex_none()
        }
    }

    fn when_hidden(self, hidden: bool) -> Self {
        if hidden { self.hidden() } else { self }
    }
}

impl<T: Styled> LayoutExt for T {}
