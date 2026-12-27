//! `components/CompareDialog.tsx`: compares the text "Compare with…" was
//! chosen on with a second text picked here, side by side or inline, with
//! whitespace and leading timestamps optionally ignored, and exports the
//! comparison as a unified diff.

use std::path::PathBuf;
use std::rc::Rc;

use muxus_core::api::SessionLogSummary;
use muxus_session::Backend;
use muxus_store::history::SessionHistoryQuery;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::dialog::{
    dialog_actions, dialog_content, dialog_paper, dialog_title, modal,
};
use muxus_ui::widgets::form_control::{FormControl, FormControlLabel};
use muxus_ui::widgets::listbox::list_subheader;
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::toggle_button::{ToggleButton, ToggleButtonGroup};
use muxus_ui::widgets::typography::{body2, text};
use muxus_ui::widgets::{Alert, AnchorBounds, Button, IconButton, bounds_probe};

use super::diff_editor::{DiffEditor, DiffLook};
use super::diff_layout::DiffMode;
use super::sources::{
    CompareText, comparable, history_compare_label, history_compare_text, local_file_compare_text,
    remote_file_compare_text, terminal_compare_text,
};
use super::text::{
    CompareOptions, UnifiedDiffOptions, prepare_compare_text, texts_match, unified_diff,
};
use crate::export::export_filename;
use crate::features::launcher::kit::{AskAnswer, AskDialog, AskRequest, PromptField, show_toast};

/// Session history records offered in the menu.
const HISTORY_LIMIT: u32 = 50;

/// An open terminal the second side can come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareTerminal {
    pub id: String,
    pub title: String,
    pub has_selection: bool,
}

/// A connected session whose files can be read over SFTP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareRemote {
    pub conn_id: String,
    pub host: String,
}

/// What the dialog reads from the window it opened in.
pub trait CompareEnv {
    fn terminals(&self, cx: &App) -> Vec<CompareTerminal>;
    /// A terminal's output (soft-wrapped rows joined), or its selection.
    fn terminal_text(&self, id: &str, selection: bool, cx: &App) -> Option<String>;
    /// Connected sessions with a file browser.
    fn remote_hosts(&self, cx: &App) -> Vec<CompareRemote>;
}

/// What the dialog asks the window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompareEvent {
    Close,
}

/// The prepared texts and their diff, for one choice of sides and options.
struct Computed {
    key: DiffKey,
    original: String,
    modified: String,
    same: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiffKey {
    second: u64,
    swapped: bool,
    options: CompareOptions,
}

pub struct CompareDialog {
    backend: Backend,
    env: Rc<dyn CompareEnv>,
    source: CompareText,
    second: Option<CompareText>,
    /// Changes with each second side, so its diff is computed again.
    second_seq: u64,
    swapped: bool,
    inline: bool,
    options: CompareOptions,
    menu_open: bool,
    menu_anchor: AnchorBounds,
    history: Option<Vec<SessionLogSummary>>,
    loading: bool,
    /// Only the last pick lands, however the loads finish.
    latest_pick: u64,
    computed: Option<Computed>,
    computing: Option<(DiffKey, Task<()>)>,
    /// The two texts in two editors (Monaco's diff editor), once there are two.
    diff: Option<Entity<DiffEditor>>,
    ask: Option<(Entity<AskDialog>, CompareRemote)>,
    focus: FocusHandle,
}

impl EventEmitter<CompareEvent> for CompareDialog {}

impl Focusable for CompareDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// Open the dialog over a window with its first side.
pub fn open_compare_dialog(
    backend: Backend,
    env: Rc<dyn CompareEnv>,
    source: CompareText,
    window: &mut Window,
    cx: &mut App,
) -> Entity<CompareDialog> {
    cx.new(|cx| CompareDialog::new(backend, env, source, window, cx))
}

impl CompareDialog {
    pub fn new(
        backend: Backend,
        env: Rc<dyn CompareEnv>,
        source: CompareText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            backend,
            env,
            source,
            second: None,
            second_seq: 0,
            swapped: false,
            inline: false,
            options: CompareOptions::default(),
            menu_open: false,
            menu_anchor: AnchorBounds::default(),
            history: None,
            loading: false,
            latest_pick: 0,
            computed: None,
            computing: None,
            diff: None,
            ask: None,
            focus,
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(CompareEvent::Close);
    }

    /// The two sides in view order.
    fn sides(&self) -> (&CompareText, Option<&CompareText>) {
        match (&self.second, self.swapped) {
            (Some(second), true) => (second, Some(&self.source)),
            (second, _) => (&self.source, second.as_ref()),
        }
    }

    fn mode(&self) -> DiffMode {
        if self.inline {
            DiffMode::Inline
        } else {
            DiffMode::SideBySide
        }
    }

    /// The second text, when what opens the dialog has it already.
    pub fn compare_with(&mut self, second: CompareText, cx: &mut Context<Self>) {
        self.pick(async move { Ok(second) }, cx);
    }

    /// One column or two, as the buttons say; too narrow a view is one column anyway.
    pub fn set_inline(&mut self, inline: bool, cx: &mut Context<Self>) {
        self.inline = inline;
        let mode = self.mode();
        if let Some(diff) = &self.diff {
            diff.update(cx, |diff, cx| diff.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// The two editors, once two texts are compared.
    pub fn diff(&self) -> Option<Entity<DiffEditor>> {
        self.diff.clone()
    }

    fn diff_key(&self) -> Option<DiffKey> {
        self.second.as_ref().map(|_| DiffKey {
            second: self.second_seq,
            swapped: self.swapped,
            options: self.options,
        })
    }

    /// Prepare both texts and diff them off the UI thread when the sides or
    /// the options changed.
    fn ensure_computed(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.diff_key() else {
            return;
        };
        if self.computed.as_ref().is_some_and(|c| c.key == key)
            || self.computing.as_ref().is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        let (left, right) = self.sides();
        let (left, right) = (
            left.text.clone(),
            right.map(|r| r.text.clone()).unwrap_or_default(),
        );
        let options = self.options;
        let work = cx.background_spawn(async move {
            let original = prepare_compare_text(&left, options);
            let modified = prepare_compare_text(&right, options);
            // "No differences" is a line check; the unified diff is only built for an export.
            let same = texts_match(&original, &modified, options.ignore_whitespace);
            (original, modified, same)
        });
        let task = cx.spawn(async move |this, cx| {
            let (original, modified, same) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.diff_key() != Some(key) {
                    return;
                }
                this.computing = None;
                let ignore = options.ignore_whitespace;
                match &this.diff {
                    Some(diff) => diff.update(cx, |diff, cx| {
                        diff.set_ignore_whitespace(ignore, cx);
                        diff.set_texts(original.clone(), modified.clone(), cx);
                    }),
                    None => {
                        let mode = this.mode();
                        let (original, modified) = (original.clone(), modified.clone());
                        this.diff = Some(cx.new(|cx| {
                            let mut diff = DiffEditor::new(original, modified, mode, cx)
                                .with_look(DiffLook::COMPARE);
                            diff.set_ignore_whitespace(ignore, cx);
                            diff
                        }));
                    }
                }
                this.computed = Some(Computed {
                    key,
                    original,
                    modified,
                    same,
                });
                cx.notify();
            });
        });
        self.computing = Some((key, task));
    }

    /// `pick`: load a second side; only the last pick lands.
    fn pick<F>(&mut self, load: F, cx: &mut Context<Self>)
    where
        F: std::future::Future<Output = Result<CompareText, String>> + 'static,
    {
        self.menu_open = false;
        self.loading = true;
        self.latest_pick += 1;
        let request = self.latest_pick;
        cx.spawn(async move |this, cx| {
            let side = load.await.and_then(comparable);
            let _ = this.update(cx, |this, cx| {
                if request != this.latest_pick {
                    return;
                }
                this.loading = false;
                match side {
                    Ok(side) => {
                        this.second = Some(side);
                        this.second_seq += 1;
                        this.ensure_computed(cx);
                    }
                    Err(message) => show_toast(Status::Error, message, cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn open_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_open = true;
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let page = backend
                .session_history(SessionHistoryQuery {
                    limit: HISTORY_LIMIT,
                    ..SessionHistoryQuery::default()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.history = page.ok().map(|page| page.sessions);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_terminal(
        &mut self,
        terminal: CompareTerminal,
        selection: bool,
        cx: &mut Context<Self>,
    ) {
        let text = self.env.terminal_text(&terminal.id, selection, cx);
        self.pick(
            async move {
                let text = text.ok_or_else(|| "That terminal is closed.".to_string())?;
                Ok(terminal_compare_text(&terminal.title, text, selection))
            },
            cx,
        );
    }

    fn pick_history(&mut self, session: SessionLogSummary, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        self.pick(
            async move { history_compare_text(&backend, &session).await },
            cx,
        );
    }

    fn pick_local_file(&mut self, cx: &mut Context<Self>) {
        self.menu_open = false;
        let answer = crate::util::file_dialog::pick_paths(
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Some(path) = answer
                .await
                .and_then(|paths: Vec<PathBuf>| paths.into_iter().next())
            else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.pick(async move { local_file_compare_text(&path) }, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// "File on host…": ask for the path, starting from the first side's when
    /// it was read on that connection.
    fn ask_remote_path(
        &mut self,
        remote: CompareRemote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu_open = false;
        let initial = self
            .source
            .remote
            .as_ref()
            .filter(|file| file.conn_id == remote.conn_id)
            .map(|file| file.path.clone())
            .unwrap_or_default();
        let request = AskRequest {
            title: format!("Compare with a file on {}", remote.host),
            description: None,
            confirm_label: "Compare".into(),
            destructive: false,
            prompt: Some(PromptField {
                label: "Path".into(),
                initial_value: initial,
                placeholder: None,
                allow_empty: false,
                max_len: None,
            }),
        };
        let dialog = cx.new(|cx| AskDialog::new(request, window, cx));
        cx.subscribe_in(
            &dialog,
            window,
            |this, _, answer: &AskAnswer, window, cx| {
                let Some((_, remote)) = this.ask.take() else {
                    return;
                };
                window.focus(&this.focus, cx);
                if let AskAnswer::Value(path) = answer {
                    let backend = this.backend.clone();
                    let path = path.clone();
                    this.pick(
                        async move {
                            remote_file_compare_text(&backend, &remote.conn_id, &remote.host, &path)
                                .await
                        },
                        cx,
                    );
                }
                cx.notify();
            },
        )
        .detach();
        self.ask = Some((dialog, remote));
        cx.notify();
    }

    /// The diff of the sides and options in view, once it is computed.
    fn current(&self) -> Option<&Computed> {
        let key = self.diff_key()?;
        self.computed
            .as_ref()
            .filter(|computed| computed.key == key)
    }

    fn export_diff(&mut self, cx: &mut Context<Self>) {
        let Some(computed) = self.current() else {
            return;
        };
        let (left, right) = self.sides();
        let Some(right) = right else {
            return;
        };
        let diff = unified_diff(
            &computed.original,
            &computed.modified,
            &UnifiedDiffOptions {
                original_label: left.label.clone(),
                modified_label: right.label.clone(),
                ignore_whitespace: self.options.ignore_whitespace,
                context: None,
            },
        );
        let name = export_filename(&format!("{} vs {}", left.label, right.label), "diff");
        let directory = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| {
                let downloads = home.join("Downloads");
                if downloads.is_dir() { downloads } else { home }
            })
            .unwrap_or_else(std::env::temp_dir);
        let chosen = crate::util::file_dialog::ask_save_path(&directory, &name, cx);
        cx.spawn(async move |_, cx| {
            let Some(path) = chosen.await.path().map(std::path::Path::to_path_buf) else {
                return;
            };
            if let Err(error) = std::fs::write(&path, diff) {
                cx.update(|cx| {
                    show_toast(
                        Status::Error,
                        format!("Could not save the file: {error}"),
                        cx,
                    )
                });
            }
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key != "escape" || self.ask.is_some() {
            return;
        }
        cx.stop_propagation();
        if std::mem::take(&mut self.menu_open) {
            cx.notify();
        } else {
            self.close(cx);
        }
    }

    // ---- rendering --------------------------------------------------------------------

    fn render_header(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let (left, right) = self.sides();
        let side_label = |content: SharedString, color| {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(fonts::MONO)
                .text_size(px(12.5))
                .text_color(color)
                .child(content)
        };
        let left_label = side_label(left.label.clone().into(), p.text.primary);
        let right_label = match right {
            Some(right) => side_label(right.label.clone().into(), p.text.primary),
            None => side_label("Choose the text to compare with".into(), p.text.secondary),
        };
        let compare_with = {
            let label: AnyElement = if self.loading {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(CircularProgress::new(
                        "compare-loading",
                        14.,
                        p.action.disabled,
                    ))
                    .child("Compare with…")
                    .into_any_element()
            } else {
                div().child("Compare with…").into_any_element()
            };
            div()
                .relative()
                .flex_none()
                .child(
                    Button::new("compare-with", "Compare with…")
                        .outlined()
                        .disabled(self.loading)
                        .label_element(label)
                        .on_click(cx.listener(|this, _, _, cx| this.open_menu(cx))),
                )
                .child(bounds_probe(&self.menu_anchor))
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(left_label)
            .child(
                IconButton::new("compare-swap", "SwapHoriz")
                    .tooltip("Swap sides")
                    .disabled(self.second.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.swapped = !this.swapped;
                        this.ensure_computed(cx);
                        cx.notify();
                    })),
            )
            .child(right_label)
            .child(compare_with)
            .into_any_element()
    }

    fn render_options(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let inline = self.inline;
        let view = ToggleButtonGroup::new(vec![
            ToggleButton::new("compare-side-by-side", "Side by side", !inline)
                .on_click(cx.listener(|this, _, _, cx| this.set_inline(false, cx))),
            ToggleButton::new("compare-inline", "Inline", inline)
                .on_click(cx.listener(|this, _, _, cx| this.set_inline(true, cx))),
        ])
        .inline(2., 11., 13.);
        let whitespace = self.options.ignore_whitespace;
        let timestamps = self.options.ignore_timestamps;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(16.))
            .child(div().debug_selector(|| "compare-view".into()).child(view))
            .child(
                div()
                    .debug_selector(|| "compare-ignore-whitespace".into())
                    .child(
                        FormControlLabel::new(
                            "compare-ignore-whitespace",
                            FormControl::Switch(whitespace),
                            "Ignore whitespace",
                        )
                        .small()
                        .flush()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.options.ignore_whitespace = !whitespace;
                            this.ensure_computed(cx);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                FormControlLabel::new(
                    "compare-ignore-timestamps",
                    FormControl::Switch(timestamps),
                    "Ignore leading timestamps",
                )
                .small()
                .flush()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.options.ignore_timestamps = !timestamps;
                    this.ensure_computed(cx);
                    cx.notify();
                })),
            )
            .into_any_element()
    }

    fn render_menu(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.menu_open {
            return None;
        }
        let position = menu::below(&self.menu_anchor)?;
        let mut paper = menu::paper(theme).min_w(px(240.));
        let mut items = div()
            .id("compare-menu-items")
            .flex()
            .flex_col()
            .max_h(px(420.))
            .overflow_y_scroll();
        let terminals = self.env.terminals(cx);
        if !terminals.is_empty() {
            items = items.child(list_subheader(theme, "Terminals"));
        }
        for (index, terminal) in terminals.into_iter().enumerate() {
            let output = terminal.clone();
            items = items.child(
                MenuItem::new(("compare-terminal", index), terminal.title.clone()).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.pick_terminal(output.clone(), false, cx)
                    }),
                ),
            );
            if terminal.has_selection {
                let label = format!("{} (selection)", terminal.title);
                items = items.child(MenuItem::new(("compare-selection", index), label).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.pick_terminal(terminal.clone(), true, cx)
                    }),
                ));
            }
        }
        if let Some(history) = self.history.as_ref().filter(|h| !h.is_empty()) {
            items = items.child(list_subheader(theme, "Session history"));
            for (index, session) in history.iter().enumerate() {
                let picked = session.clone();
                items =
                    items.child(
                        MenuItem::new(("compare-history", index), history_compare_label(session))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pick_history(picked.clone(), cx)
                            })),
                    );
            }
        }
        items = items.child(list_subheader(theme, "Files")).child(
            MenuItem::new("compare-local-file", "Local file…")
                .on_click(cx.listener(|this, _, _, cx| this.pick_local_file(cx))),
        );
        // The first side's connection is offered even without a terminal for it.
        let mut remotes: Vec<CompareRemote> = Vec::new();
        if let Some(file) = &self.source.remote {
            remotes.push(CompareRemote {
                conn_id: file.conn_id.clone(),
                host: file.host.clone(),
            });
        }
        for remote in self.env.remote_hosts(cx) {
            match remotes.iter_mut().find(|r| r.conn_id == remote.conn_id) {
                Some(known) => known.host = remote.host,
                None => remotes.push(remote),
            }
        }
        for (index, remote) in remotes.into_iter().enumerate() {
            let label = format!("File on {}…", remote.host);
            items = items.child(MenuItem::new(("compare-remote", index), label).on_click(
                cx.listener(move |this, _, window, cx| {
                    this.ask_remote_path(remote.clone(), window, cx)
                }),
            ));
        }
        paper = paper.child(items);
        let dismiss = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.menu_open = false;
                        cx.notify();
                    });
                },
                paper,
            )
            .into_any_element(),
        )
    }

    fn render_diff(&mut self, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let diff = self
            .diff
            .clone()
            .filter(|_| self.computed.is_some() && self.second.is_some());
        let Some(diff) = diff else {
            let content = if self.second.is_none() {
                text(
                    "Use Compare with… to pick a terminal\u{2019}s output, a session history record or a file.",
                    body2(),
                    p.text.secondary,
                )
                .into_any_element()
            } else {
                div().into_any_element()
            };
            return div()
                .flex_1()
                .min_h(px(200.))
                .child(content)
                .into_any_element();
        };
        // Monaco's diff editor in its frame; it turns to one column by itself where room
        // is short (`useInlineViewWhenSpaceIsLimited`).
        div()
            .flex_1()
            .min_h(px(200.))
            .min_w_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(p.divider)
            .rounded(px(theme.radius))
            .overflow_hidden()
            .bg(theme.components.code_surface)
            .child(diff)
            .into_any_element()
    }
}

impl Render for CompareDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_computed(cx);
        let theme = *cx.theme();
        let p = theme.palette;
        let vw = muxus_ui::zoom::unzoom(window.viewport_size().width);
        let vh = muxus_ui::zoom::unzoom(window.viewport_size().height);
        let header = self.render_header(&theme, cx);
        let options = self.render_options(cx);
        let diff = self.render_diff(&theme);
        let current = self.current().map(|computed| computed.same);
        let same = current == Some(true);
        let exportable = current == Some(false);
        let weak = cx.entity().downgrade();

        // `maxWidth="lg" fullWidth`, `height: min(780px, 90vh)`.
        let paper = dialog_paper(&theme)
            .w(px(1200f32.min(vw - 64.)))
            .h(px(780f32.min(vh * 0.9)))
            .child(dialog_title(&theme).pb(px(8.)).child("Compare"))
            .child(
                dialog_content(&theme, true, false)
                    .gap(px(10.))
                    .child(header)
                    .child(options)
                    .when(same, |content| {
                        content.child(Alert::new(Status::Info, "No differences."))
                    })
                    .child(diff),
            )
            .child(
                dialog_actions()
                    .px(px(24.))
                    .pb(px(16.))
                    .child(
                        Button::new("compare-export", "Export diff")
                            .start_icon("FileDownloadOutlined")
                            .disabled(!exportable)
                            .on_click(cx.listener(|this, _, _, cx| this.export_diff(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("compare-close", "Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                    ),
            );
        let menu = self.render_menu(&theme, cx);
        let mut root = div()
            .id("compare-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .font_family(fonts::UI)
            .text_color(p.text.primary)
            .child(modal(
                paper,
                Some(Rc::new(move |_, cx: &mut App| {
                    let _ = weak.update(cx, |this, cx| this.close(cx));
                })),
            ))
            .children(menu);
        if let Some((ask, _)) = &self.ask {
            root = root.child(ask.clone());
        }
        root
    }
}
