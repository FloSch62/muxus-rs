//! What the menus of a tab and of the top bar share (`TabStrip.tsx`, `TopBar.tsx`,
//! `session-actions.ts`): renaming a tab, the switches of session logging, a tab in a window
//! of its own, and the list of a host's open sessions. The menu of a tab itself is
//! `tab_menu.rs`.

use muxus_app::features::notices::tab_strip::{RenameTabEvent, open_rename_tab_dialog};
use muxus_app::model::{ProfileKind, SessionProfile};
use muxus_app::session::LinkInput;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_core::protocol::TerminalClientMessage;
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::{Context, Div, ElementId, ParentElement, Styled, Window, div, px};
use muxus_ui::icon::icon;
use muxus_ui::theme::{ActiveTheme, Status};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};

use crate::ui::shell::AppShell;

/// Which logging switch a menu item flips.
#[derive(Clone, Copy, Debug)]
pub enum LoggingChange {
    Enabled(bool),
    Paused(bool),
    CaptureInput(bool),
    StopFile,
}

impl AppShell {
    /// `setRenaming`: the rename dialog for a tab.
    pub fn open_rename_tab(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let dialog = open_rename_tab_dialog(&tab, window, cx);
        self.mount_overlay(
            "rename-tab",
            dialog,
            window,
            cx,
            |this, _, event: &RenameTabEvent, window, cx| {
                // `commitRename`: its name may have changed while the dialog was open.
                if let RenameTabEvent::Rename { tab_id, title } = event
                    && let Some(patch) = this
                        .tabs
                        .tab(tab_id)
                        .and_then(|tab| muxus_app::state::tab_titles::rename_patch(tab, title))
                {
                    let named = patch.title.clone();
                    this.tabs.update(tab_id, patch);
                    // The active history record follows the tab's name.
                    if let Some(title) = named {
                        this.send_to_session(
                            tab_id,
                            LinkInput::message(TerminalClientMessage::SetTitle { title }),
                            cx,
                        );
                    }
                    this.tabs_changed(cx);
                }
                this.close_overlay("rename-tab", window, cx);
            },
        );
    }

    /// `terminal.setLogging`: one switch of the session's logging.
    pub fn set_logging(
        &mut self,
        tab_id: &str,
        switch: LoggingChange,
        cx: &mut Context<Self>,
    ) -> bool {
        let (enabled, paused, capture_input, log_to_file) = match switch {
            LoggingChange::Enabled(on) => (Some(on), None, None, None),
            LoggingChange::Paused(on) => (None, Some(on), None, None),
            LoggingChange::CaptureInput(on) => (None, None, Some(on), None),
            LoggingChange::StopFile => (None, None, None, Some(false)),
        };
        self.send_to_session(
            tab_id,
            LinkInput::message(TerminalClientMessage::SetLogging {
                enabled,
                paused,
                capture_input,
                log_to_file,
                log_file_path: None,
            }),
            cx,
        )
    }

    /// `requestLogSessionToFile`: ask where (the backend suggests a file), then start.
    pub fn request_log_session_to_file(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let Some(profile) = tab.profile.as_ref().and_then(SessionProfile::as_terminal) else {
            return;
        };
        let Some(backend) = self.data.backend() else {
            return;
        };
        let tab_id = tab_id.to_string();
        cx.spawn(async move |this, cx| {
            let suggested = match backend
                .suggest_session_log_file(profile, Some(&tab.title))
                .await
            {
                Ok(path) => std::path::PathBuf::from(path),
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.show_toast(Status::Error, error.message, cx)
                    });
                    return;
                }
            };
            let directory = suggested
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default();
            let name = suggested
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let name = name.unwrap_or_else(|| "session.log".into());
            let chosen =
                cx.update(|cx| muxus_app::util::file_dialog::ask_save_path(&directory, &name, cx));
            let Some(file) = chosen.await.path().map(std::path::Path::to_path_buf) else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let sent = this.send_to_session(
                    &tab_id,
                    LinkInput::message(TerminalClientMessage::SetLogging {
                        enabled: None,
                        paused: None,
                        capture_input: None,
                        log_to_file: Some(true),
                        log_file_path: Some(file.to_string_lossy().into_owned()),
                    }),
                    cx,
                );
                if !sent {
                    this.show_toast(Status::Error, "The session is no longer connected.", cx);
                }
            });
        })
        .detach();
    }

    /// The logging items both terminal menus show (`TopBar.tsx`).
    pub fn logging_menu_items(
        &mut self,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> Vec<MenuItem> {
        let Some(enabled) = tab.logging_enabled else {
            return Vec::new();
        };
        let id = tab.id.clone();
        let mut items = Vec::new();
        items.push(
            MenuItem::new(
                "logging-toggle",
                if enabled {
                    "Stop session logging"
                } else {
                    "Start session logging"
                },
            )
            .icon(if enabled {
                "StopCircleOutlined"
            } else {
                "PlayCircleOutlineOutlined"
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| {
                    this.menu = None;
                    this.set_logging(&id, LoggingChange::Enabled(!enabled), cx);
                    cx.notify();
                }
            })),
        );
        let file = tab.log_file_path.clone();
        items.push(
            MenuItem::new(
                "logging-file",
                if file.is_some() {
                    "Stop logging to file"
                } else {
                    "Log session to file…"
                },
            )
            .icon(if file.is_some() {
                "StopCircleOutlined"
            } else {
                "EditNoteOutlined"
            })
            .on_click(cx.listener({
                let id = id.clone();
                let stop = file.is_some();
                move |this, _, _, cx| {
                    this.menu = None;
                    if stop {
                        this.set_logging(&id, LoggingChange::StopFile, cx);
                    } else {
                        this.request_log_session_to_file(&id, cx);
                    }
                    cx.notify();
                }
            })),
        );
        if let Some(path) = file.clone() {
            items.push(
                MenuItem::new("logging-show-file", "Show log file")
                    .icon("FolderOpenOutlined")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        cx.reveal_path(std::path::Path::new(&path));
                        cx.notify();
                    })),
            );
        }
        if enabled || file.is_some() {
            let paused = tab.logging_paused;
            let capture = tab.capture_input;
            items.push(
                MenuItem::new(
                    "logging-pause",
                    if paused {
                        "Resume session logging"
                    } else {
                        "Pause session logging"
                    },
                )
                .icon(if paused {
                    "PlayCircleOutlineOutlined"
                } else {
                    "PauseCircleOutlineOutlined"
                })
                .on_click(cx.listener({
                    let id = id.clone();
                    move |this, _, _, cx| {
                        this.menu = None;
                        this.set_logging(&id, LoggingChange::Paused(!paused), cx);
                        cx.notify();
                    }
                })),
            );
            items.push(
                MenuItem::new(
                    "logging-capture",
                    if capture {
                        "Suppress sensitive input"
                    } else {
                        "Record input (may include secrets)"
                    },
                )
                .icon(if capture {
                    "VisibilityOffOutlined"
                } else {
                    "KeyboardAltOutlined"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.set_logging(&id, LoggingChange::CaptureInput(!capture), cx);
                    cx.notify();
                })),
            );
        }
        items
    }

    /// `openTabInNewWindow` / `moveTabToNewWindow`: the session in a window of its own (a
    /// new session there; a move closes this tab once the new one is open).
    pub fn open_tab_in_new_window(
        &mut self,
        tab: &TerminalTab,
        moving: bool,
        cx: &mut Context<Self>,
    ) {
        // What the tab is called goes along, with the name Muxus gave it under a name of
        // the person's.
        let Some(muxus_core::api::AppWindowLaunch::Session {
            profile,
            title,
            auto_title,
            color,
        }) = muxus_app::state::session_actions::session_launch(tab)
        else {
            // A tab without a session has nothing to hand over: it leaves this window for
            // an empty one, as one dragged out of the window does.
            if moving {
                crate::ui::open_main_window(crate::ui::MainWindowLaunch::Blank, cx);
                self.tabs.close(&tab.id);
                self.tabs_changed(cx);
            }
            return;
        };
        // A move takes the live session along (the new window attaches to it); without one
        // (or for a copy) the new window starts its own.
        let transfer = if moving {
            self.detach_terminal(&tab.id, cx)
        } else {
            None
        };
        crate::ui::open_main_window(
            crate::ui::MainWindowLaunch::Session {
                profile: Box::new(profile),
                title,
                auto_title,
                color,
                transfer,
            },
            cx,
        );
        if moving {
            self.tabs.close(&tab.id);
            self.tabs_changed(cx);
        }
    }
}

/// Output lines shown per session (`PREVIEW_LINES`).
const PREVIEW_LINES: usize = 2;

impl AppShell {
    /// `HostSessionsMenu`: the host's open sessions, newest status and folder, and a new one.
    pub fn host_sessions_menu(
        &mut self,
        host: &muxus_app::hosts::ManagedHost,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let key = host.key();
        let sessions: Vec<TerminalTab> =
            muxus_app::features::launcher::sessions::host_session_tabs(
                &self.tabs.root,
                &self.tabs.tabs,
                &key,
            )
            .into_iter()
            .cloned()
            .collect();
        let numbers: std::collections::HashMap<String, usize> =
            muxus_app::state::tabs::tabs_in_order(&self.tabs.root, &self.tabs.tabs)
                .into_iter()
                .enumerate()
                .map(|(index, tab)| (tab.id.clone(), index + 1))
                .collect();
        let active = self.tabs.active_id.clone();
        let header = if sessions.len() == 1 {
            "1 open session".to_string()
        } else {
            format!("{} open sessions", sessions.len())
        };
        // A dense list (`dense: true`): 11px subheader on a 28px line.
        let mut paper = menu::paper(&theme).min_w(px(260.)).max_w(px(380.)).child(
            div()
                .px(px(16.))
                .h(px(28.))
                .flex()
                .items_center()
                .text_size(px(11.))
                .font_weight(muxus_ui::gpui_kit::FontWeight(500.))
                .text_color(p.text.secondary)
                .child(header),
        );
        for tab in sessions {
            let detail = match tab.status {
                TabStatus::Connected => tab.terminal_cwd.clone(),
                TabStatus::Connecting => Some("Connecting…".to_string()),
                TabStatus::Interrupted => Some(
                    tab.failure_reason
                        .clone()
                        .unwrap_or_else(|| "Connection interrupted".into()),
                ),
                TabStatus::Closed => Some("Disconnected — select to reconnect".into()),
                TabStatus::Idle => None,
            };
            let current = active.as_deref() == Some(tab.id.as_str());
            let where_ = if current {
                "Current tab".to_string()
            } else {
                format!(
                    "Tab {}",
                    numbers
                        .get(&tab.id)
                        .map(usize::to_string)
                        .unwrap_or_default()
                )
            };
            // `recentLines(2)`: enough output to tell same-named sessions apart.
            let preview: Vec<String> = self
                .terminals
                .get(&tab.id)
                .map(|terminal| {
                    terminal
                        .view
                        .read(cx)
                        .emulator()
                        .recent_lines(PREVIEW_LINES)
                })
                .unwrap_or_default();
            let glyph = tab
                .profile
                .as_ref()
                .map(|profile| {
                    if let Some(icon) = muxus_app::sidebar::kind_icon::environment_tab_icon(profile)
                    {
                        icon
                    } else if profile.kind() == ProfileKind::Local {
                        "Terminal"
                    } else {
                        muxus_app::sidebar::kind_icon::host_kind_icon_name(profile.kind())
                    }
                })
                .unwrap_or("Terminal");
            let glyph_ink = tab
                .color
                .as_deref()
                .and_then(try_hex)
                .unwrap_or(p.text.secondary);
            let dot = match tab.status {
                TabStatus::Connected => p.success.main,
                TabStatus::Connecting | TabStatus::Interrupted => p.warning.main,
                TabStatus::Closed | TabStatus::Idle => p.text.disabled,
            };
            let badge = div()
                .relative()
                .flex()
                .flex_none()
                .mt(px(2.))
                .child(icon(glyph, 16., glyph_ink))
                .child(
                    div()
                        .absolute()
                        .right(px(-3.))
                        .bottom(px(-2.))
                        .size(px(7.))
                        .rounded_full()
                        .bg(dot)
                        .border_2()
                        .border_color(p.background_paper),
                );
            let mut body = div().flex().flex_col().min_w_0().child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .min_w_0()
                    .child(
                        div().flex_1().min_w_0().child(
                            muxus_ui::label::label(tab.title.clone())
                                .size(13.)
                                .weight(450.)
                                .color(p.text.primary),
                        ),
                    )
                    .child(
                        muxus_ui::label::label(where_)
                            .size(11.)
                            .color(p.text.secondary)
                            .no_truncate(),
                    ),
            );
            if let Some(detail) = detail {
                body = body.child(
                    muxus_ui::label::label(detail)
                        .size(11.5)
                        .color(p.text.secondary),
                );
            }
            if !preview.is_empty() {
                let mut lines = div()
                    .mt(px(4.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .bg(p.action.hover)
                    .flex()
                    .flex_col();
                for line in preview {
                    lines = lines.child(
                        muxus_ui::label::label(line)
                            .family(muxus_ui::theme::fonts::MONO)
                            .size(10.5)
                            .line_height(15.75)
                            .color(p.text.secondary),
                    );
                }
                body = body.child(lines);
            }
            let item = MenuItem::new(
                ElementId::Name(format!("host-session-{}", tab.id).into()),
                tab.title.clone(),
            )
            .prefix(badge, 10.)
            .body(body)
            .selected(current);
            let id = tab.id.clone();
            let closed = tab.status == TabStatus::Closed;
            paper = paper.child(item.on_click(cx.listener(move |this, _, window, cx| {
                this.menu = None;
                this.tabs.activate(&id);
                if closed {
                    this.tabs.reconnect(&[id.as_str()], None);
                }
                this.focused_tab = None;
                this.focus_terminal(&id, window, cx);
                this.tabs_changed(cx);
            })));
        }
        let host = host.clone();
        paper.child(menu_divider(&theme)).child(
            MenuItem::new("host-session-new", "New session")
                .prefix(icon("Add", 16., p.action.active), 10.)
                .body(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div().flex_1().child(
                                muxus_ui::label::label("New session")
                                    .size(13.)
                                    .color(p.text.primary),
                            ),
                        )
                        .child(
                            muxus_ui::label::label("Middle-click")
                                .size(11.)
                                .color(p.text.secondary)
                                .no_truncate(),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.open_host(&host, true, None, cx);
                })),
        )
    }
}
