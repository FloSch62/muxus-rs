//! What the user does to a terminal from menus and the keyboard: the
//! terminal's context menu (`TerminalViewImpl.tsx`), the top bar's terminal
//! actions menu (`TopBar.tsx`), the `terminal.*` keyboard commands
//! (`keymap/commands.ts`), clipboard paste with its preview, and exports.

use muxus_app::export::export_filename;
use muxus_app::keymap::bindings::KeybindingOverrides;
use muxus_app::keymap::hints::chord_label;
use muxus_app::model::SessionProfile;
use muxus_app::session::LinkInput;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_core::environments::EnvironmentTarget;
use muxus_core::protocol::TerminalClientMessage;
use muxus_term_view::muxus_term::send_break::{is_line_session, session_attached, supports_break};
use muxus_term_view::muxus_term::serialize::serialize_as_html;
use muxus_term_view::muxus_term::special_keys::{
    SPECIAL_KEYS, SpecialKeyTab, can_send_special_key, is_libvirt_console, special_key,
    special_key_description, supports_special_keys,
};
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, ClipboardEntry, Context, Div, Entity, IntoElement, ParentElement,
    Styled, Window, div,
};
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::{ActiveTheme, Status};
use muxus_ui::widgets::menu::{self, menu_divider};
use muxus_ui::widgets::{MenuItem, Submenu};

use crate::ui::paste_dialog::{PasteDialog, PasteDialogEvent};
use crate::ui::terminal::{line_session_facts, tab_environment};

use crate::ui::shell::AppShell;

impl AppShell {
    /// A dialog has the keyboard: menus and terminal focus stay away.
    pub fn modal_open(&self) -> bool {
        self.paste_dialog.is_some()
            || self.confirm.is_some()
            || self.prompt_dialog.is_some()
            || self.modal_overlay_open()
            || self.features.vault_blocking
    }

    /// `pasteFromClipboard`: text is pasted (previewed when it spans lines),
    /// an image becomes a path the shell can read.
    pub fn paste_clipboard(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            self.paste_text(tab_id, &text, cx);
            return;
        }
        if item
            .entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::Image(_)))
            && let Some(view) = self.terminal_of(tab_id)
        {
            // The view asks for the image path the same way its own paste does.
            view.update(cx, |_, cx| {
                cx.emit(muxus_term_view::TerminalViewEvent::ClipboardWithoutText)
            });
        }
    }

    /// Show the paste preview for a multi-line paste into `tab_id`.
    pub fn open_paste_dialog(
        &mut self,
        tab_id: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = self.terminal_of(tab_id)
            && view.read(cx).is_search_open()
        {
            view.update(cx, |view, cx| view.close_search(window, cx));
        }
        // A bracketed paste keeps the delays alone: it shows no prompt after each line.
        let bracketed = self
            .terminal_of(tab_id)
            .is_some_and(|view| view.read(cx).emulator().bracketed_paste());
        let pacing =
            muxus_core::paste_pacing::paste_pacing_for(&self.paste_pacing(tab_id), bracketed);
        let mirrored = self
            .multi_exec
            .read(cx)
            .state()
            .mirrored_tab_ids(tab_id)
            .len()
            .saturating_sub(1);
        let (family, size, line_height) = (
            self.prefs.font_family.clone(),
            self.prefs.mono_font_size as f32,
            self.prefs.line_height as f32,
        );
        let tab = tab_id.to_string();
        let dialog = cx.new(|cx| {
            PasteDialog::new(
                tab,
                text,
                pacing,
                mirrored,
                &family,
                size,
                line_height,
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(&dialog, window, Self::on_paste_dialog_event);
        self.menu = None;
        self.paste_dialog = Some((dialog, subscription));
        cx.notify();
    }

    fn on_paste_dialog_event(
        &mut self,
        dialog: &Entity<PasteDialog>,
        event: &PasteDialogEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = dialog.read(cx).tab_id.clone();
        self.paste_dialog = None;
        if let PasteDialogEvent::Confirm {
            text,
            line_delay_ms,
        } = event
        {
            self.paste_into_session(&tab_id, text, Some(*line_delay_ms), true, cx);
        }
        self.focus_terminal(&tab_id, window, cx);
        cx.notify();
    }

    /// `saveTerminalOutput`: save what a terminal holds right now, scrollback and screen, as
    /// plain text or as HTML that keeps the colors. It reads the terminal itself, so the session
    /// needs no logging and may have ended, and the tab may be in the background. False for a
    /// tab without a terminal.
    pub fn save_terminal_output(
        &mut self,
        tab_id: &str,
        html: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = self.terminal_of(tab_id) else {
            return false;
        };
        let title = self
            .tabs
            .tab(tab_id)
            .map(|tab| tab.title.clone())
            .unwrap_or_default();
        let content = {
            let view = view.read(cx);
            if html {
                let settings = view.settings();
                serialize_as_html(view.emulator(), &settings.font_family, settings.font_size)
            } else {
                view.emulator().buffer_text()
            }
        };
        let name = export_filename(&title, if html { "html" } else { "txt" });
        let directory = std::env::var_os("HOME")
            .map(std::path::PathBuf::from)
            .map(|home| {
                let downloads = home.join("Downloads");
                if downloads.is_dir() { downloads } else { home }
            })
            .unwrap_or_else(std::env::temp_dir);
        let chosen = muxus_app::util::file_dialog::ask_save_path(&directory, &name, cx);
        cx.spawn(async move |this, cx| {
            let Some(path) = chosen.await.path().map(std::path::Path::to_path_buf) else {
                return;
            };
            if let Err(err) = std::fs::write(&path, content) {
                let _ = this.update(cx, |this, cx| {
                    this.show_toast(Status::Error, format!("Could not save the file: {err}"), cx)
                });
            }
        })
        .detach();
        true
    }

    fn special_key_tab(tab: &TerminalTab) -> SpecialKeyTab {
        SpecialKeyTab {
            profile_kind: tab.profile.as_ref().map(SessionProfile::kind),
            // Tabs of this window are sessions; none is a tool beside one.
            tool: false,
            editor_active: tab.active_editor_path.is_some(),
            terminal_shown: tab.terminal_shown == Some(true),
        }
    }

    /// `canSendSpecialKey`: a terminal that is connected, or an SSH console that is attached and
    /// may still be waiting for its first byte of output.
    pub fn can_send_special_key(&self, tab_id: &str) -> bool {
        self.tabs.tab(tab_id).is_some_and(|tab| {
            let (kind, status, connection) = line_session_facts(tab);
            can_send_special_key(
                Some(Self::special_key_tab(tab)),
                tab.status == TabStatus::Connected,
                session_attached(kind, status, connection),
            )
        })
    }

    /// `isLibvirtConsole`: a libvirt guest's serial console, which Ctrl+] detaches.
    pub fn is_libvirt_console(&self, tab_id: &str) -> bool {
        self.tabs.tab(tab_id).is_some_and(|tab| {
            is_libvirt_console(
                tab.profile.as_ref().map(SessionProfile::kind),
                matches!(
                    tab_environment(tab),
                    Some(EnvironmentTarget::LibvirtConsole { .. })
                ),
            )
        })
    }

    /// `sendSpecialKey`: send the key a command of [`SPECIAL_KEYS`] names into one tab. A
    /// deliberate send targets just this session, like BREAK, even during multi-execution.
    /// `terminal.send-ctrl-bracket-right` is what detaches a libvirt console.
    pub fn send_special_key(&mut self, tab_id: &str, key_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(key) = special_key(key_id) else {
            return false;
        };
        if !self.can_send_special_key(tab_id) {
            return false;
        }
        self.terminal_of(tab_id).is_some_and(|view| {
            view.update(cx, |view, cx| {
                view.send_keyboard_input(key.data.as_bytes(), cx)
            })
        })
    }

    /// The menus' **Send special key** row for a tab, with the list it opens beside it
    /// (`SpecialKeyMenuItem`). `None` for a tab that takes no keys.
    pub fn special_key_menu(&mut self, tab_id: &str, cx: &mut Context<Self>) -> Option<Submenu> {
        let (enabled, rows) = self.special_key_rows(tab_id, cx)?;
        Some(
            Submenu::new("send-special-key", "Send special key")
                .icon("KeyboardOutlined")
                .disabled(!enabled)
                .children(rows),
        )
    }

    /// The rows of the menus' **Send special key** list for a tab (`SpecialKeyMenuItem`): one
    /// per key, named by what it sends and what that does, then Send BREAK where the line
    /// carries one. `None` for a tab that takes no keys; the flag says whether the list is
    /// greyed out.
    pub fn special_key_rows(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(bool, Vec<AnyElement>)> {
        let tab = self.tabs.tab(tab_id)?;
        if !supports_special_keys(Some(Self::special_key_tab(tab))) {
            return None;
        }
        let theme = *cx.theme();
        let (kind, _, _) = line_session_facts(tab);
        let carries_break = supports_break(kind);
        let focused = self.tabs.active_id.as_deref() == Some(tab_id);
        let libvirt = self.is_libvirt_console(tab_id);
        let enabled = self.can_send_special_key(tab_id);
        let overrides = KeybindingOverrides::default();
        let keycap = |label: &'static str| {
            div()
                .w(muxus_ui::gpui_kit::px(58.))
                .flex()
                .justify_center()
                .child(menu::chord_hint(label, &theme))
        };
        let mut rows: Vec<AnyElement> = SPECIAL_KEYS
            .iter()
            .map(|key| {
                let (id, key_id) = (tab_id.to_string(), key.id);
                MenuItem::new(key.id, special_key_description(key, libvirt))
                    .leading(keycap(if key.label == "Escape" {
                        "Esc"
                    } else {
                        key.label
                    }))
                    .chord(focused.then(|| chord_label(key.id, &overrides)).flatten())
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send_special_key(&id, key_id, cx);
                        this.close_terminal_menu(&id, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        if carries_break {
            let id = tab_id.to_string();
            rows.push(menu_divider(&theme).into_any_element());
            rows.push(
                MenuItem::new("terminal-send-break", "Send BREAK")
                    .leading(
                        div()
                            .w(muxus_ui::gpui_kit::px(58.))
                            .flex()
                            .justify_center()
                            .child(muxus_ui::icon::icon(
                                "PowerInputOutlined",
                                20.,
                                theme.palette.action.active,
                            )),
                    )
                    .chord(
                        focused
                            .then(|| chord_label("terminal.send-break", &overrides))
                            .flatten(),
                    )
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send_break(&id, cx);
                        this.close_terminal_menu(&id, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        Some((!enabled, rows))
    }

    /// The terminal's right-click menu (`rightClickAction: menu`).
    pub fn terminal_menu(&mut self, tab_id: &str, selection: &str, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let id = tab_id.to_string();
        let selection = selection.to_string();
        let compare_selection = selection.clone();
        let has_selection = !selection.is_empty();
        // The menu names the keys as they are bound now, like every other menu.
        let overrides = KeybindingOverrides::default();
        let chord = |id: &str| chord_label(id, &overrides);
        let special_keys = self.special_key_menu(tab_id, cx);
        let mut paper = menu::paper(&theme)
            .child(
                MenuItem::new("terminal-copy", "Copy")
                    .icon("ContentCopy")
                    .chord(chord("terminal.copy"))
                    .disabled(!has_selection)
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.copy_text(selection.clone(), cx);
                            if let Some(view) = this.terminal_of(&id) {
                                view.update(cx, |view, cx| view.clear_selection(cx));
                            }
                            this.close_terminal_menu(&id, window, cx);
                        }
                    })),
            )
            .child(
                MenuItem::new("terminal-paste", "Paste")
                    .icon("ContentPaste")
                    .chord(chord("terminal.paste"))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.close_terminal_menu(&id, window, cx);
                            this.paste_clipboard(&id, cx);
                        }
                    })),
            );
        if let Some(special_keys) = special_keys {
            paper = paper.child(special_keys);
        }
        paper
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("terminal-select-all", "Select all")
                    .icon("SelectAll")
                    .chord(chord("terminal.select-all"))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            if let Some(view) = this.terminal_of(&id) {
                                view.update(cx, |view, cx| view.select_all(cx));
                            }
                            this.close_terminal_menu(&id, window, cx);
                        }
                    })),
            )
            .child(
                MenuItem::new("terminal-find", "Find")
                    .icon("Search")
                    .chord(chord("terminal.find"))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.menu = None;
                            if let Some(view) = this.terminal_of(&id) {
                                view.update(cx, |view, cx| view.open_search(window, cx));
                            }
                            cx.notify();
                        }
                    })),
            )
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("terminal-save-output", "Save output as text…")
                    .icon("DescriptionOutlined")
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.save_terminal_output(&id, false, cx);
                            this.close_terminal_menu(&id, window, cx);
                        }
                    })),
            )
            .child(
                MenuItem::new("terminal-save-output-html", "Save output as HTML…")
                    .icon("CodeOutlined")
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, window, cx| {
                            this.save_terminal_output(&id, true, cx);
                            this.close_terminal_menu(&id, window, cx);
                        }
                    })),
            )
            .child(
                MenuItem::new("terminal-compare", "Compare with…")
                    .icon("CompareArrows")
                    .on_click(cx.listener({
                        let id = id.clone();
                        let selection = compare_selection.clone();
                        move |this, _, window, cx| {
                            this.compare_terminal(&id, &selection, cx);
                            this.close_terminal_menu(&id, window, cx);
                        }
                    })),
            )
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("terminal-clear", "Clear scrollback")
                    .icon("DeleteSweepOutlined")
                    .chord(chord("terminal.clear"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(view) = this.terminal_of(&id) {
                            view.update(cx, |view, cx| view.clear(cx));
                        }
                        this.close_terminal_menu(&id, window, cx);
                    })),
            )
    }

    /// `closeCtxMenu`: the menu goes and the terminal takes the keyboard back.
    fn close_terminal_menu(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.focus_terminal(tab_id, window, cx);
        cx.notify();
    }

    /// The top bar's "Terminal actions" menu, for the active tab.
    pub fn terminal_actions_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let overrides = KeybindingOverrides::default();
        let chord = |id: &str| chord_label(id, &overrides);
        let active = self.tabs.active_id.clone().unwrap_or_default();
        let tab = self.tabs.tab(&active).cloned();
        let zoom = self
            .terminal_of(&active)
            .map(|view| view.read(cx).zoom_percent())
            .unwrap_or(100);
        // Send text file exists for serial, Telnet and SSH tabs.
        let line_session = tab
            .as_ref()
            .is_some_and(|tab| is_line_session(line_session_facts(tab).0));
        let can_send_text_file = self.can_send_text_file(&active);
        let special_keys = self.special_key_menu(&active, cx);
        let mut paper = menu::paper(&theme)
            .child(
                MenuItem::new("find", "Find")
                    .icon("SearchOutlined")
                    .chord(chord("terminal.find"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        if this.tabs.active_id.is_some() {
                            this.tabs.request_search();
                        }
                        cx.notify();
                    })),
            )
            .child(
                MenuItem::new("select-all", "Select all")
                    .icon("SelectAll")
                    .chord(chord("terminal.select-all"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.menu = None;
                        if let Some(view) = this.active_terminal() {
                            view.update(cx, |view, cx| view.select_all(cx));
                            if let Some(id) = this.tabs.active_id.clone() {
                                this.focus_terminal(&id, window, cx);
                            }
                        }
                        cx.notify();
                    })),
            )
            .child(
                MenuItem::new("copy-all", "Copy all output")
                    .icon("ContentCopy")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        if let Some(view) = this.active_terminal() {
                            let text = view.read(cx).emulator().buffer_text();
                            this.copy_text(text, cx);
                            this.show_toast(Status::Success, "Terminal output copied.", cx);
                        }
                        cx.notify();
                    })),
            )
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("save-output", "Save output as text…")
                    .icon("DescriptionOutlined")
                    .chord(chord("terminal.save-output"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        if let Some(id) = this.tabs.active_id.clone() {
                            this.save_terminal_output(&id, false, cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                MenuItem::new("save-output-html", "Save output as HTML…")
                    .icon("CodeOutlined")
                    .chord(chord("terminal.save-output-html"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        if let Some(id) = this.tabs.active_id.clone() {
                            this.save_terminal_output(&id, true, cx);
                        }
                        cx.notify();
                    })),
            );
        if let Some(tab) = tab.as_ref().filter(|tab| tab.logging_enabled.is_some()) {
            paper = paper.child(menu_divider(&theme));
            for item in self.logging_menu_items(tab, cx) {
                paper = paper.child(item);
            }
        }
        if special_keys.is_some() || line_session {
            paper = paper.child(menu_divider(&theme));
        }
        if let Some(special_keys) = special_keys {
            paper = paper.child(special_keys);
        }
        if line_session {
            paper = paper.child(
                MenuItem::new("send-text-file", "Send text file…")
                    .icon("UploadFileOutlined")
                    .chord(chord("terminal.send-text-file"))
                    .disabled(!can_send_text_file)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.menu = None;
                        if let Some(id) = this.tabs.active_id.clone() {
                            this.request_send_text_file(&id, window, cx);
                        }
                        cx.notify();
                    })),
            );
        }
        paper
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("clear", "Clear scrollback")
                    .icon("DeleteSweepOutlined")
                    .chord(chord("terminal.clear"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        if let Some(view) = this.active_terminal() {
                            view.update(cx, |view, cx| view.clear(cx));
                        }
                        cx.notify();
                    })),
            )
            .child(menu_divider(&theme))
            // The zoom items keep the menu open, so the percentage can be watched.
            .child(
                MenuItem::new("zoom-in", "Zoom in")
                    .icon("ZoomIn")
                    .chord(chord("terminal.zoom-in"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(view) = this.active_terminal() {
                            view.update(cx, |view, cx| view.zoom_in(cx));
                        }
                        cx.notify();
                    })),
            )
            .child(
                MenuItem::new("zoom-out", "Zoom out")
                    .icon("ZoomOut")
                    .chord(chord("terminal.zoom-out"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(view) = this.active_terminal() {
                            view.update(cx, |view, cx| view.zoom_out(cx));
                        }
                        cx.notify();
                    })),
            )
            .child(
                MenuItem::new("zoom-reset", "Reset zoom")
                    .leading(
                        div()
                            .ui_font(12., 400.)
                            .text_color(theme.palette.action.active)
                            .child(format!("{zoom}%")),
                    )
                    .chord(chord("terminal.zoom-reset"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(view) = this.active_terminal() {
                            view.update(cx, |view, cx| view.zoom_reset(cx));
                        }
                        cx.notify();
                    })),
            )
    }

    /// Run a `terminal.*` (or other UI-side) keyboard command. `None` when
    /// the id is not one of them; `Some(false)` leaves the key to the terminal.
    pub fn run_ui_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let active = self.tabs.active_id.clone();
        let view = self.active_terminal();
        let handled = match id {
            "terminal.copy" => match &view {
                Some(view) if view.read(cx).has_selection() => {
                    let text = view.read(cx).selection_text();
                    self.copy_text(text, cx);
                    // The next right click pastes again, instead of copying the same text.
                    view.update(cx, |view, cx| view.clear_selection_unless_found(cx));
                    true
                }
                _ => false,
            },
            "terminal.paste" => match &active {
                Some(id) if view.is_some() => {
                    let id = id.clone();
                    self.paste_clipboard(&id, cx);
                    true
                }
                _ => false,
            },
            "terminal.select-all" => match &view {
                Some(view) => {
                    view.update(cx, |view, cx| view.select_all(cx));
                    true
                }
                None => false,
            },
            "terminal.clear" => match &view {
                Some(view) => {
                    view.update(cx, |view, cx| view.clear(cx));
                    true
                }
                None => false,
            },
            "terminal.zoom-in" | "terminal.zoom-out" | "terminal.zoom-reset" => match &view {
                Some(view) => {
                    view.update(cx, |view, cx| match id {
                        "terminal.zoom-in" => view.zoom_in(cx),
                        "terminal.zoom-out" => view.zoom_out(cx),
                        _ => view.zoom_reset(cx),
                    });
                    true
                }
                None => false,
            },
            "terminal.save-output" | "terminal.save-output-html" => match &active {
                Some(tab) => {
                    let tab = tab.clone();
                    self.save_terminal_output(&tab, id == "terminal.save-output-html", cx)
                }
                None => false,
            },
            // The special keys go to the focused terminal only, never to the ones mirroring it.
            key if special_key(key).is_some() => match &active {
                Some(tab) => {
                    let tab = tab.clone();
                    self.send_special_key(&tab, key, cx)
                }
                None => false,
            },
            "terminal.send-break" => match &active {
                Some(id) => {
                    let id = id.clone();
                    self.send_break(&id, cx)
                }
                None => false,
            },
            "terminal.send-text-file" => match &active {
                Some(id) => {
                    let id = id.clone();
                    self.request_send_text_file(&id, window, cx)
                }
                None => false,
            },
            "terminal.cancel-login-sequence" => match &active {
                Some(id)
                    if self
                        .tabs
                        .tab(id)
                        .is_some_and(|tab| tab.login_sequence.is_some()) =>
                {
                    let id = id.clone();
                    self.send_to_session(
                        &id,
                        LinkInput::message(TerminalClientMessage::CancelLoginSequence),
                        cx,
                    )
                }
                _ => false,
            },
            "tab.close" => match &active {
                Some(id) => {
                    let id = id.clone();
                    self.request_close_tabs(vec![id], window, cx);
                    true
                }
                None => false,
            },
            // The focused pane, or the tab when the canvas has a single pane.
            "pane.close" => {
                if matches!(
                    self.tabs.root,
                    muxus_app::state::workspace_layout::PaneNode::Pane(_)
                ) {
                    match &active {
                        Some(id) => {
                            let id = id.clone();
                            self.request_close_tabs(vec![id], window, cx);
                            true
                        }
                        None => false,
                    }
                } else {
                    let pane = self.tabs.active_pane_id.clone();
                    self.request_close_pane(&pane, window, cx);
                    true
                }
            }
            // Ctrl+A / Ctrl+E, as Command+Left/Right send in VS Code and Ghostty.
            "terminal.line-start" => self.type_keystroke(b"\x01", cx),
            "terminal.line-end" => self.type_keystroke(b"\x05", cx),
            "terminal.command-menu" => self.open_command_menu(window, cx),
            "terminal.send-secret" => view.is_some() && self.open_send_secret_menu(window, cx),
            "terminal.multi-exec" => {
                self.toggle_multi_exec(cx);
                true
            }
            "terminal.force-reconnect-all" => self.request_force_reconnect_all(window, cx),
            "app.status-bar" => {
                self.prefs.show_status_bar = !self.prefs.show_status_bar;
                self.prefs_changed(cx);
                true
            }
            _ => return None,
        };
        Some(handled)
    }
}

impl AppShell {
    /// `typeKeystroke`: bytes sent as a key typed in the active terminal (with its host's keys
    /// and echo, `sendKeyboardInput`), mirrored like one under multi-execution. `false` without
    /// a live session there, so the key goes on.
    pub fn type_keystroke(&mut self, data: &[u8], cx: &mut Context<Self>) -> bool {
        let Some(id) = self.tabs.active_id.clone() else {
            return false;
        };
        let Some(view) = self.terminal_of(&id) else {
            return false;
        };
        if !view.update(cx, |view, cx| view.send_keyboard_input(data, cx)) {
            return false;
        }
        self.mirror_input(&id, data, cx);
        true
    }

    /// `requestForceReconnectAll`: replace every remote connection, after asking.
    pub fn request_force_reconnect_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let remote: Vec<_> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| muxus_app::state::tabs::is_remote_session_tab(tab))
            .collect();
        if remote.is_empty() {
            return false;
        }
        let count = remote.len();
        let live = remote
            .iter()
            .filter(|tab| tab.status != muxus_app::state::tabs::TabStatus::Closed)
            .count();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        self.open_confirm(
            crate::ui::confirm::ConfirmRequest {
                title: format!("Force reconnect {count} remote session{}?", plural(count)),
                description: Some(if live > 0 {
                    format!(
                        "This ends {live} live or connecting session{} and starts fresh connections in the same tabs. Remote programs survive only when they run in tmux or screen.",
                        plural(live)
                    )
                } else {
                    "This starts fresh connections for every remote tab.".into()
                }),
                confirm_label: "Force reconnect all".into(),
                destructive: live > 0,
                checkbox: None,
                action: crate::ui::confirm::ConfirmAction::ForceReconnectAll,
            },
            window,
            cx,
        );
        true
    }
}
