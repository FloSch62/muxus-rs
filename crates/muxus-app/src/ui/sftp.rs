//! The file browser and remote editors in the window (`AppShell.tsx`, `Sidebar.tsx`,
//! `file-browser.ts`): the SFTP panel beside an SSH terminal, the browser docked in the
//! sidebar, open files above their terminal, the SFTP window, and files dropped on terminals.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::sftp::background_transfers::background_transfer_cards;
use muxus_app::features::sftp::docked::{DockedEvent, DockedFileBrowser, DockedTab, sidebar_rail};
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::file_side::{FileSideEvent, SideTab, side_store};
use muxus_app::features::sftp::panel::SftpPanelEvent;
use muxus_app::features::sftp::placement::{
    self, BrowserTabFacts, FileBrowserPlacement, SidebarView,
};
use muxus_app::features::sftp::terminal_drop::{
    TerminalDropTab, drop_intent, handle_terminal_drop, terminal_drop_overlay,
};
use muxus_app::features::sftp::window::{
    SftpWindowLaunch, SignInDialog, open_sftp_window, set_sign_in_dialog,
};
use muxus_app::keymap::bindings::KeybindingOverrides;
use muxus_app::keymap::hints::chord_label;
use muxus_app::model::SessionProfile;
use muxus_app::state::tab_state::EditorPosition;
use muxus_app::state::tabs::{TabPatch, TabStatus, TerminalTab, tab_lost_connection};
use muxus_ssh::sftp::local::local_native_path;
use muxus_term::drop_paths::{DroppedPathStyle, ShellQuoting};
use muxus_term::file_drop::DropSessionStatus;
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, Bounds, Context, Entity, ExternalPaths, FocusHandle,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Pixels, Styled, Subscription,
    Window, canvas, deferred, div,
};
use muxus_ui::theme::ActiveTheme;

use crate::ui::paste_progress::paste_progress_overlay;
use crate::ui::prefs::Side;
use crate::ui::prompts::{PromptAnswer, PromptDialog, PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;

fn session_prompt(prompt: DialPrompt) -> SessionPrompt {
    match prompt {
        DialPrompt::Auth(info) => SessionPrompt::Auth(info),
        DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
    }
}

/// The sign-in questions of a file browser window are asked in the dialogs of this window
/// (`WindowDialPrompts`, which every window of the client mounts).
pub fn install_sign_in_dialog(cx: &mut muxus_ui::gpui_kit::App) {
    let show =
        |prompt, reply: async_channel::Sender<DialAnswer>, window: &mut Window, cx: &mut _| {
            let remember = SettingsPrefs::global(cx)
                .is_some_and(|prefs| prefs.read(cx).prefs().remember_passwords_by_default);
            let prompt = session_prompt(prompt);
            let dialog =
                cx.new(|cx| PromptDialog::new(String::new(), prompt, remember, window, cx));
            let answers = cx.subscribe(&dialog, move |_, answer: &PromptAnswer, _| {
                let answer = match answer.clone() {
                    PromptAnswer::Auth(response) => DialAnswer::Auth(response),
                    PromptAnswer::HostKey(accept) | PromptAnswer::Certificate(accept) => {
                        DialAnswer::HostKey(accept)
                    }
                };
                let _ = reply.try_send(answer);
            });
            SignInDialog {
                view: dialog.into(),
                answers,
            }
        };
    set_sign_in_dialog(Rc::new(show), cx);
}

/// The window's file browsers and editors.
#[derive(Default)]
pub struct SftpState {
    /// Each tab's open files.
    editors: HashMap<String, (Entity<RemoteEditorWorkspace>, Subscription)>,
    /// The file browser, one of the sidebar's panels.
    docked: Option<(Entity<DockedFileBrowser>, Subscription)>,
    /// The sidebar's view: the hosts, or the active session's files.
    pub sidebar_view: SidebarView,
    rail_focus: Option<FocusHandle>,
    /// The sidebar's file browser is spread over the panes ("Fill the window").
    pub full: bool,
    /// Where the sidebar's panel is in the window, to spread the browser from there.
    full_room: Rc<Cell<Option<FullRoom>>>,
    /// Hears the sign-in questions of the window's second side.
    side_events: Option<Subscription>,
}

/// Where the sidebar's panel is, and how wide the window.
type FullRoom = (Bounds<Pixels>, Pixels);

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
        conn_id: tab.conn_id.clone(),
        status: status_name(tab.status).into(),
        sftp_available: tab.sftp_available,
        system_open_ssh: tab.system_open_ssh == Some(true),
    }
}

impl AppShell {
    fn placement(&self) -> FileBrowserPlacement {
        FileBrowserPlacement {
            sidebar_collapsed: self.prefs.sidebar_collapsed,
            focus_mode: self.focus_mode,
            sidebar_view: self.sftp.sidebar_view,
            // The sidebar's panel is open whenever the sidebar is.
            sidebar_panel_open: true,
        }
    }

    /// `showFileBrowser`: bring the browser on screen. Showing a view also brings back a
    /// hidden sidebar. It follows the active tab, so the caller activates the one whose
    /// files it wants.
    pub fn show_file_browser(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tabs.activate(tab_id);
        let mut placement = self.placement();
        placement::show_file_browser(&mut placement);
        self.place_file_browser(placement, cx);
    }

    /// Where the browser is now, written back to what the placement was read from.
    fn place_file_browser(&mut self, placement: FileBrowserPlacement, cx: &mut Context<Self>) {
        self.sftp.sidebar_view = placement.sidebar_view;
        if self.prefs.sidebar_collapsed != placement.sidebar_collapsed {
            self.prefs.sidebar_collapsed = placement.sidebar_collapsed;
            self.prefs_changed(cx);
        }
        self.tabs_changed(cx);
    }

    /// `toggleFileBrowser`: show the browser, or put it away and bring the hosts back.
    pub fn toggle_file_browser(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let mut placement = self.placement();
        if !placement::is_file_browser_shown(&placement) {
            self.tabs.activate(tab_id);
        }
        placement::toggle_file_browser(&mut placement);
        self.place_file_browser(placement, cx);
    }

    /// Whether the browser is on screen (the top bar's button).
    pub fn file_browser_shown(&self, _tab_id: &str) -> bool {
        placement::is_file_browser_shown(&self.placement())
    }

    /// `openEditor`: a remote (or local) file above the tab's terminal.
    pub fn open_editor(&mut self, tab_id: &str, path: &str, cx: &mut Context<Self>) {
        self.open_editor_file(tab_id, path, false, None, cx);
    }

    /// `openEditor(tabId, path, preview, position)`: as a `preview`, the file takes the tab of
    /// the one that was only being looked at; with a `position`, the cursor goes to that line
    /// and column once the file is loaded.
    pub fn open_editor_file(
        &mut self,
        tab_id: &str,
        path: &str,
        preview: bool,
        position: Option<EditorPosition>,
        cx: &mut Context<Self>,
    ) {
        self.tabs.open_editor_at(tab_id, path, preview, position);
        // An editor that is open already jumps once per call; a new one takes the tab's.
        if let Some(position) = position
            && let Some((editor, _)) = self.sftp.editors.get(tab_id)
        {
            editor.update(cx, |editor, cx| editor.reveal(path, position, cx));
        }
        self.tabs.activate(tab_id);
        self.tabs_changed(cx);
    }

    fn open_sftp_window_for(&mut self, tab_id: &str, path: String, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let Some(conn_id) = placement::file_browser_connection(Some(&facts(&tab))) else {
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
            // The editor's temporary tab is the editor's to build: until then a file that is
            // only looked at opens like any other.
            SftpPanelEvent::OpenFile(path) | SftpPanelEvent::PreviewFile(path) => {
                // The file opens in the session's tab, which the files would cover.
                self.sftp.full = false;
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
                self.open_editor(tab_id, &path, cx)
            }
            SftpPanelEvent::FullChanged(full) => {
                self.sftp.full = *full;
                cx.notify();
            }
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
            SftpPanelEvent::WidthChanged(width) => {
                self.prefs.sftp_panel_width = f64::from(*width);
                self.prefs_changed(cx);
            }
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
                    editor.set_preview_path(tab.preview_editor_path.clone(), cx);
                    editor.set_source(source, cx);
                    editor.set_terminal_shown(!editor_shown, window, cx);
                    editor.set_active(active, window, cx);
                });
                continue;
            }
            let mut options = RemoteEditorOptions::new(tab_id.clone(), source);
            options.paths = tab.editor_paths.clone();
            options.active_path = tab.active_editor_path.clone();
            options.position = tab.editor_position;
            options.preview_path = tab.preview_editor_path.clone();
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
                        RemoteEditorEvent::Keep(path) => this.tabs.keep_editor(&id, path),
                        RemoteEditorEvent::Close(path) => this.tabs.close_editor(&id, path),
                        RemoteEditorEvent::Open(path) => this.tabs.open_editor(&id, path),
                        RemoteEditorEvent::ShowTerminal => {
                            this.tabs.show_terminal(&id);
                        }
                    }
                    this.tabs_changed(cx);
                });
            self.sftp.editors.insert(tab_id, (editor, subscription));
        }

        // The file browser follows the active tab.
        {
            let shown = self.sftp.sidebar_view == SidebarView::Files
                && !self.prefs.sidebar_collapsed
                && !self.focus_mode;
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
                    let subscription =
                        cx.subscribe(&docked, |this, _, event: &DockedEvent, cx| match event {
                            DockedEvent::Panel { tab_id, event } => {
                                let tab_id = tab_id.clone();
                                this.on_panel_event(&tab_id, event, cx)
                            }
                        });
                    self.sftp.docked = Some((docked.clone(), subscription));
                    docked
                }
            };
            // Changing views or closing the sidebar always ends the overlay.
            if !shown {
                self.sftp.full = false;
            }
            let full = self.sftp.full;
            let open: HashSet<String> = self.tabs.tabs.iter().map(|tab| tab.id.clone()).collect();
            let has_files = docked.update(cx, |docked, cx| {
                docked.set_shown(shown, window, cx);
                docked.set_active_tab(active, window, cx);
                docked.forget_places(&|tab_id| open.contains(tab_id));
                docked.set_full(full && docked.has_files(), cx);
                docked.has_files()
            });
            if !has_files {
                self.sftp.full = false;
            }
        }
        // The second side of a file browser can show the files of any open session.
        let side_tabs: Vec<SideTab> = self
            .tabs
            .tabs
            .iter()
            .map(|tab| SideTab {
                id: tab.id.clone(),
                title: tab.title.clone(),
                facts: facts(tab),
                profile: tab.profile.clone(),
            })
            .collect();
        let side = side_store(window, cx);
        if self.sftp.side_events.is_none() {
            // A host the second side connects to signs in through this window's questions.
            let events = cx.subscribe(&side, |this, _, event: &FileSideEvent, cx| match event {
                FileSideEvent::Prompt { key, prompt, reply } => {
                    let reply = Some(PromptReply::Tunnel(reply.clone()));
                    this.queue_prompt(key.clone(), session_prompt(prompt.clone()), reply, cx);
                }
                FileSideEvent::Withdraw { key } => this.close_prompts_of(key, cx),
            });
            self.sftp.side_events = Some(events);
        }
        if side.read(cx).tabs() != side_tabs.as_slice() {
            side.update(cx, |side, cx| side.set_tabs(side_tabs, cx));
        }
    }

    /// A terminal tab's body: its open files above the terminal (the editors' strip stays
    /// while the terminal is in front), with the file browser beside them.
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
            // The transfers no file browser on screen shows. They belong to the window:
            // once it draws `BackgroundTransferProgress` over its content, this goes.
            .children(background_transfer_cards(cx))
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

    /// The sidebar's rail and its views: the hosts tree and the file browser.
    pub fn render_sidebar_views(
        &mut self,
        cx: &mut Context<Self>,
    ) -> (Option<AnyElement>, AnyElement) {
        let view = self.sftp.sidebar_view;
        let hosts = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when_hidden(view != SidebarView::Hosts)
            .child(self.sidebar.clone());
        let mut content = div().flex().flex_col().flex_1().min_h_0().child(hosts);
        if let Some((browser, _)) = &self.sftp.docked {
            let room = self.sftp.full_room.clone();
            let probe = canvas(
                move |bounds, window, _| room.set(Some((bounds, window.viewport_size().width))),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full();
            let spread = self.sftp.full.then(|| self.sftp.full_room.get()).flatten();
            let files = div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .when_hidden(view != SidebarView::Files)
                .child(probe);
            content = content.child(match spread {
                // Over the panes rather than beside them, from the sidebar to the far edge
                // of the window: the panes are never resized. Esc brings it back.
                Some((bounds, window_width)) => {
                    let on_right = self.prefs.sidebar_position == Side::Right;
                    let width = if on_right {
                        bounds.origin.x + bounds.size.width
                    } else {
                        window_width - bounds.origin.x
                    };
                    let mut sheet = div()
                        .id("file-browser-full")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .w(width)
                        .flex()
                        .flex_col()
                        .occlude()
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                this.sftp.full = false;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(browser.clone());
                    sheet = if on_right {
                        sheet.right_0()
                    } else {
                        sheet.left_0()
                    };
                    files.child(deferred(sheet))
                }
                None => files.child(browser.clone()),
            });
        }
        let rail = Some({
            let focus = self
                .sftp
                .rail_focus
                .get_or_insert_with(|| cx.focus_handle())
                .clone();
            let on_right = self.prefs.sidebar_position == Side::Right;
            let shell = cx.entity().downgrade();
            sidebar_rail(
                view,
                on_right,
                &focus,
                move |view, _, cx| {
                    let _ = shell.update(cx, |this, cx| {
                        this.sftp.sidebar_view = view;
                        cx.notify();
                    });
                },
                cx,
            )
            .into_any_element()
        });
        (rail, content.into_any_element())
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
