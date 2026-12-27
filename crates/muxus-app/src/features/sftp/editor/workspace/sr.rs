//! Nokia SR OS and SR Linux configs in the editor: the file in front is mirrored to the srpls
//! language server, and the status bar's item, its menus, Go to path and the SR Tree are drawn
//! here (`SrLanguageStatus.tsx`, `SrGoToPathDialog.tsx`, `SrTreePanel.tsx`, `sr-edits.ts`).

use muxus_core::sr_language::{
    SrConfigFormat, SrDocumentState, SrInventoryNode, SrInventoryState, SrLanguageCall,
    SrLanguageId, SrServerState, SrServerStatus, SrVersions,
};
use muxus_ui::syntax::{MONARCH_GENERAL_TEXT, MonacoTokens};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::layer::{DIALOG_LAYER, window_layer};
use muxus_ui::widgets::tooltip::{AnchorBounds, bounds_probe};
use muxus_ui::widgets::typography::mono;
use muxus_ui::widgets::{Autocomplete, AutocompleteOption, Dialog, DialogWidth};
use serde_json::Value;

use super::*;
use crate::features::settings::{SettingsSection, SettingsTarget, open_settings_window};
use crate::features::sr_language::connection::{self, SrLanguageEvent, SrLanguageStore};
use crate::features::sr_language::goto_path::{self, PathEntry};
use crate::features::sr_language::providers::{
    self, STRUCTURE_DELAY, SrDocument, SrStructure, TOKENS_DELAY,
};
use crate::features::sr_language::status::{Tone, model_download, release_choices, summarize};
use crate::features::sr_language::tree;

/// The most rows of the SR Tree that are drawn.
const TREE_ROWS: usize = 2_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SrMenu {
    Main,
    Versions,
    Platforms,
}

struct TreeState {
    doc: String,
    nodes: Option<Vec<SrInventoryNode>>,
    problem: Option<String>,
    collapsed: HashSet<String>,
    _load: Option<Task<()>>,
}

struct GotoPath {
    path: String,
    doc: String,
    input: Entity<InputState>,
    /// None while they are read.
    paths: Option<Vec<PathEntry>>,
    problem: Option<String>,
    /// The text Enter last took as the path to go to (the field's `value`): Enter takes
    /// the same text once.
    committed: Option<String>,
    _events: Subscription,
}

/// What the SR item of the status bar has open.
#[derive(Default)]
pub(super) struct SrUi {
    menu: Option<(SrMenu, Point<Pixels>)>,
    /// Where the item of the status bar was painted: its menus open from its corner.
    anchor: AnchorBounds,
    /// None while they are read.
    versions: Option<SrVersions>,
    platforms: Option<Vec<String>>,
    error: Option<String>,
    tree_open: bool,
    tree: Option<TreeState>,
    goto: Option<GotoPath>,
    /// The configs srpls gave no folds and no outline for when it was asked: it is asked
    /// again once their server runs.
    unanswered: HashSet<String>,
    /// Whether SR configs were checked when the files were last looked at.
    enabled: Option<bool>,
}

fn sr_states(
    language: SrLanguageId,
    doc: &str,
    cx: &mut App,
) -> (bool, Option<SrServerState>, Option<SrDocumentState>) {
    let store = SrLanguageStore::global(cx);
    let store = store.read(cx);
    (
        connection::enabled(cx),
        store.server(language).cloned(),
        store.document(doc).cloned(),
    )
}

impl RemoteEditorWorkspace {
    /// The file in front when it is an SR config: its path, its language and its name among
    /// the servers' files.
    fn sr_front(&self, cx: &App) -> Option<(String, SrLanguageId, String)> {
        if self.options.terminal_shown {
            return None;
        }
        let path = self.options.active_path.clone()?;
        let document = self.documents.get(&path)?;
        let first_line = document.editor.read(cx).text().slice_line(0).to_string();
        let language = SrLanguageId::parse(&self.language(&path, &first_line))?;
        let doc = SrDocument::doc_id(&self.options.tab_id, &path);
        Some((path, language, doc))
    }

    /// The file of `path` is, or is no longer, an SR config that is checked: its language
    /// server is told.
    pub(super) fn sync_sr(&mut self, path: &str, language: &str, cx: &mut Context<Self>) {
        let wanted = SrLanguageId::parse(language).filter(|_| connection::enabled(cx));
        let doc = SrDocument::doc_id(&self.options.tab_id, path);
        let styles = MonacoTokens::for_theme(cx.theme().app, MONARCH_GENERAL_TEXT);
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        if document.sr.as_ref().map(|sr| sr.language) == wanted {
            return;
        }
        if let Some(sr) = document.sr.take() {
            sr.close(&document.editor, cx);
            document.features.set_external(Vec::new());
        }
        if let Some(language) = wanted {
            let sr = SrDocument::open(doc, language, &document.editor, cx);
            sr.set_indent(document.tab_size, document.hard_tabs);
            sr.color(&document.editor, styles, Duration::ZERO, cx);
            document.sr = Some(sr);
            self.sr_structure_load(path, Duration::ZERO, cx);
        } else {
            // The folds are the highlighter's again, and there is no outline.
            document
                .features
                .set_server_folds(None, &document.editor, cx);
            document.outline = None;
        }
    }

    /// Ask srpls what folds in the config of `path` and what its outline is, `delay` from
    /// now.
    fn sr_structure_load(&mut self, path: &str, delay: Duration, cx: &mut Context<Self>) {
        let Some(sr) = self
            .documents
            .get(path)
            .and_then(|document| document.sr.clone())
        else {
            return;
        };
        let (this, path) = (cx.weak_entity(), path.to_string());
        sr.structure(delay, cx, move |answer, cx| {
            let _ = this.update(cx, |this, cx| {
                this.sr_structure(&path, answer, cx);
            });
        });
    }

    /// What srpls answered: the config folds by its blocks, as Monaco folds by a folding
    /// provider's answer and by nothing else.
    fn sr_structure(&mut self, path: &str, answer: SrStructure, cx: &mut Context<Self>) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        if document.sr.is_none() {
            return;
        }
        match answer {
            SrStructure::Folding(folding) => {
                if folding.is_none() {
                    self.sr_ui.unanswered.insert(path.to_string());
                } else {
                    self.sr_ui.unanswered.remove(path);
                }
                let lines = document.editor.read(cx).text().lines_len();
                let folds = providers::fold_lines(&folding.unwrap_or(Value::Null), lines);
                document
                    .features
                    .set_server_folds(Some(folds), &document.editor, cx);
            }
            SrStructure::Symbols(symbols) => {
                let outline = providers::symbols(&symbols.unwrap_or(Value::Null));
                if let Some(document) = self.documents.get_mut(path) {
                    document.outline = Some(Rc::new(outline));
                }
                self.goto_symbol_outline(path, cx);
            }
        }
        cx.notify();
    }

    /// The text of an SR config changed: the server hears of it, the cursor goes into a
    /// block a completion just wrote, and highlighting and the tree follow.
    pub(super) fn sr_text_changed(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let Some(sr) = document.sr.clone() else {
            return;
        };
        let editor = document.editor.clone();
        sr.set_indent(document.tab_size, document.hard_tabs);
        let (text, cursor) = {
            let state = editor.read(cx);
            (state.text().clone(), state.cursor())
        };
        sr.text_changed(&text, cx);
        if let Some(offset) = sr.snippet_cursor(&text, cursor) {
            let position = text.offset_to_position(offset);
            editor.update(cx, |state, cx| {
                state.set_cursor_position(position, window, cx);
            });
        }
        let styles = MonacoTokens::for_theme(cx.theme().app, MONARCH_GENERAL_TEXT);
        sr.color(&editor, styles, TOKENS_DELAY, cx);
        self.sr_structure_load(path, STRUCTURE_DELAY, cx);
        if self.sr_ui.tree_open {
            self.sr_tree_load(tree::REFRESH, cx);
        }
    }

    /// What the language servers say.
    pub(super) fn sr_event(&mut self, event: &SrLanguageEvent, cx: &mut Context<Self>) {
        match event {
            SrLanguageEvent::Diagnostics { doc, diagnostics } => {
                let found = self.documents.iter_mut().find_map(|(path, document)| {
                    let sr = document.sr.as_ref().filter(|sr| &sr.doc == doc)?;
                    let _ = sr;
                    let text = document.editor.read(cx).text().clone();
                    document
                        .features
                        .set_external(providers::markers(diagnostics, &text));
                    Some(path.clone())
                });
                if let Some(path) = found {
                    self.analyze(&path, cx);
                    cx.notify();
                }
            }
            SrLanguageEvent::Refresh(language) => {
                let styles = MonacoTokens::for_theme(cx.theme().app, MONARCH_GENERAL_TEXT);
                let mut refreshed = Vec::new();
                for (path, document) in &self.documents {
                    if let Some(sr) = document.sr.as_ref().filter(|sr| sr.language == *language) {
                        sr.color(&document.editor, styles.clone(), Duration::ZERO, cx);
                        refreshed.push(path.clone());
                    }
                }
                for path in refreshed {
                    self.sr_structure_load(&path, Duration::ZERO, cx);
                }
            }
            SrLanguageEvent::State => {
                // A tree that could not be read is read again once the server is further.
                if self
                    .sr_ui
                    .tree
                    .as_ref()
                    .is_some_and(|tree| tree.nodes.is_none() || tree.problem.is_some())
                {
                    self.sr_tree_load(Duration::ZERO, cx);
                }
                // So are the folds and the outline of a config that got none.
                let store = SrLanguageStore::global(cx);
                let waiting: Vec<String> = self
                    .sr_ui
                    .unanswered
                    .iter()
                    .filter(|path| {
                        self.documents
                            .get(*path)
                            .and_then(|document| document.sr.as_ref())
                            .and_then(|sr| store.read(cx).server(sr.language))
                            .is_some_and(|server| server.status == SrServerStatus::Running)
                    })
                    .cloned()
                    .collect();
                for path in waiting {
                    self.sr_ui.unanswered.remove(&path);
                    self.sr_structure_load(&path, Duration::ZERO, cx);
                }
                cx.notify();
            }
        }
    }

    /// The setting applies at once to every file already open.
    pub(super) fn sr_setting_changed(&mut self, cx: &mut Context<Self>) {
        let enabled = connection::enabled(cx);
        if self.sr_ui.enabled.replace(enabled) == Some(enabled) {
            return;
        }
        let paths: Vec<String> = self.documents.keys().cloned().collect();
        for path in paths {
            self.analyze(&path, cx);
        }
        cx.notify();
    }

    /// A file's tab closed: its language server forgets it.
    pub(super) fn forget_sr(document: &Document, cx: &mut App) {
        if let Some(sr) = &document.sr {
            sr.forget(cx);
        }
    }

    /// Format Document for an SR config: srpls writes it. Whether this was one.
    pub(super) fn sr_format(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(path) = self.options.active_path.clone() else {
            return false;
        };
        let Some(document) = self.documents.get(&path) else {
            return false;
        };
        let Some(sr) = document.sr.clone() else {
            return false;
        };
        let (tab_size, insert_spaces) = (document.tab_size as u32, !document.hard_tabs);
        let ask = sr.ask(
            |doc| SrLanguageCall::Format {
                doc,
                tab_size,
                insert_spaces,
            },
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Some(answer) = ask.await else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(document) = this.documents.get(&path) else {
                    return;
                };
                let text = document.editor.read(cx).text().clone();
                if let Some(formatted) = providers::apply_edits(&text, &answer) {
                    this.sr_replace_text(&path, formatted, None, window, cx);
                }
            });
        })
        .detach();
        true
    }

    /// Put text the language server rewrote into the editor as one edit, so Ctrl+Z takes it
    /// back, and move to `line` (zero-based) when given.
    fn sr_replace_text(
        &mut self,
        path: &str,
        text: String,
        line: Option<i32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let editor = document.editor.clone();
        let text = with_line_endings(&text, document.crlf);
        if editor.read(cx).value().as_ref() != text {
            let position = editor.read(cx).cursor_position();
            editor.update(cx, |state, cx| {
                state.select_all(window, cx);
                state.replace(text, window, cx);
                state.set_cursor_position(position, window, cx);
            });
        }
        match line {
            Some(line) if line >= 0 => self.sr_reveal_line(path, line, window, cx),
            _ => editor.update(cx, |state, cx| state.focus(window, cx)),
        }
    }

    /// Put the cursor at the start of a zero-based line's text and bring it to the middle.
    fn sr_reveal_line(
        &mut self,
        path: &str,
        line: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let editor = document.editor.clone();
        let position = {
            let text = editor.read(cx).text();
            let row = (line.max(0) as usize).min(text.lines_len().saturating_sub(1));
            let content = text.slice_line(row).to_string();
            let column = content
                .find(|c: char| !c.is_whitespace())
                .map_or(1, |index| content[..index].chars().count() + 1);
            EditorPosition {
                line_number: row as u32 + 1,
                column: column as u32,
            }
        };
        self.reveal(path, position, cx);
        editor.update(cx, |state, cx| state.focus(window, cx));
    }

    fn sr_close_menu(&mut self, cx: &mut Context<Self>) {
        self.sr_ui.menu = None;
        self.sr_ui.error = None;
        cx.notify();
    }

    fn sr_setup(
        &mut self,
        language: SrLanguageId,
        version: Option<String>,
        cx: &mut Context<Self>,
    ) {
        SrLanguageStore::global(cx).update(cx, |store, _| store.setup(language, version));
        self.sr_close_menu(cx);
    }

    /// Ask for the releases or the platforms and show them in their menu.
    fn sr_open_list(&mut self, menu: SrMenu, language: SrLanguageId, cx: &mut Context<Self>) {
        let Some((_, position)) = self.sr_ui.menu else {
            return;
        };
        self.sr_ui.menu = Some((menu, position));
        self.sr_ui.versions = None;
        self.sr_ui.platforms = None;
        let call = if menu == SrMenu::Versions {
            SrLanguageCall::Versions { language }
        } else {
            SrLanguageCall::Platforms { language }
        };
        let call = SrLanguageStore::global(cx).update(cx, |store, cx| store.call(call, cx));
        cx.spawn(async move |this, cx| {
            let answer = call.await.ok();
            let _ = this.update(cx, |this, cx| {
                if menu == SrMenu::Versions {
                    this.sr_ui.versions = Some(
                        answer
                            .and_then(|answer| serde_json::from_value(answer).ok())
                            .unwrap_or_default(),
                    );
                } else {
                    this.sr_ui.platforms = Some(
                        answer
                            .and_then(|answer| serde_json::from_value(answer).ok())
                            .unwrap_or_default(),
                    );
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Run a call that answers the file's new text (a release or platform written into it, a
    /// conversion): the menu closes when it worked and says why when it did not.
    fn sr_rewrite(
        &mut self,
        call: impl FnOnce(String) -> SrLanguageCall,
        // A release picked by hand is wanted: its models follow.
        models: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, language, doc)) = self.sr_front(cx) else {
            return;
        };
        let wanted = models.filter(|version| {
            self.sr_ui
                .versions
                .as_ref()
                .is_some_and(|versions| !versions.installed.contains(version))
        });
        let store = SrLanguageStore::global(cx);
        let call = store.update(cx, |store, cx| {
            store.call_about(&doc, call(doc.clone()), cx)
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = call.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                Ok(answer) => {
                    match &answer {
                        Value::String(text) => {
                            this.sr_replace_text(&path, text.clone(), None, window, cx);
                        }
                        other => {
                            if let Some(content) = other.get("content").and_then(Value::as_str) {
                                let line = other
                                    .get("cursorLine")
                                    .and_then(Value::as_i64)
                                    .map(|line| line as i32);
                                this.sr_replace_text(&path, content.to_string(), line, window, cx);
                            }
                        }
                    }
                    if let Some(version) = wanted {
                        store.update(cx, |store, _| store.setup(language, Some(version)));
                    }
                    this.sr_close_menu(cx);
                }
                Err(message) => {
                    this.sr_ui.error = Some(message);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Write the SR config in front the other way: braces as flat paths, flat paths as
    /// braces. The cursor stays on the line it was on.
    pub fn sr_convert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let Some(document) = self.documents.get(&path) else {
            return;
        };
        let cursor_line = document.editor.read(cx).cursor_position().line as i32;
        self.sr_rewrite(
            |doc| SrLanguageCall::Convert { doc, cursor_line },
            None,
            window,
            cx,
        );
    }

    /// What the status bar says of the SR config in front; none for any other file.
    pub fn sr_summary(&self, cx: &mut App) -> Option<String> {
        let (_, language, doc) = self.sr_front(cx)?;
        let (enabled, server, document) = sr_states(language, &doc, cx);
        Some(summarize(language, enabled, server.as_ref(), document.as_ref()).text)
    }

    /// Show or hide the SR Tree beside the editor.
    pub fn show_sr_tree(&mut self, open: bool, cx: &mut Context<Self>) {
        self.sr_ui.tree_open = open;
        self.sr_ui.tree = None;
        if open {
            self.sr_tree_load(Duration::ZERO, cx);
        }
        cx.notify();
    }

    /// The rows the SR Tree shows, each with its depth; none while it is closed or read.
    pub fn sr_tree_rows(&self) -> Option<Vec<(usize, String)>> {
        let state = self.sr_ui.tree.as_ref().filter(|_| self.sr_ui.tree_open)?;
        Some(
            tree::rows(state.nodes.as_ref()?, &state.collapsed)
                .into_iter()
                .map(|row| (row.depth, row.label))
                .collect(),
        )
    }

    /// Open the menu of the status bar's SR item: upward from the item's corner.
    pub fn show_sr_menu(&mut self, cx: &mut Context<Self>) {
        let position = self
            .sr_ui
            .anchor
            .get()
            .map(|bounds| bounds.origin)
            .unwrap_or_default();
        self.sr_ui.menu = Some((SrMenu::Main, position));
        self.sr_ui.error = None;
        cx.notify();
    }

    /// Open Go to path for the SR config in front.
    pub fn open_sr_goto_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sr_open_goto(window, cx);
    }

    // --- the status bar's item and its menus --------------------------------------------------

    pub(super) fn render_sr_status(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (_, language, doc) = self.sr_front(cx)?;
        let (enabled, server, document) = sr_states(language, &doc, cx);
        let summary = summarize(language, enabled, server.as_ref(), document.as_ref());
        let p = theme.palette;
        let (fg, hover) = (p.text.secondary, p.action.hover);
        let mark = |glyph: &'static str, status| {
            label(glyph)
                .size(11.)
                .line_height(22.)
                .color(theme.status_text_color(status))
                .no_truncate()
        };
        let mut item = div()
            .id("editor-status-sr")
            .relative()
            .flex()
            .flex_shrink(1.)
            .min_w_0()
            .items_center()
            .gap(px(7.))
            .h(px(22.))
            .px(px(6.))
            .max_w(px(320.))
            .overflow_hidden()
            .rounded(px(3.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover));
        match summary.tone {
            Tone::Ok => item = item.child(mark("✓", Status::Success)),
            Tone::Warn => item = item.child(mark("⚠", Status::Warning)),
            Tone::Busy => item = item.opacity(0.8),
            Tone::Normal => {}
        }
        Some(
            item.child(label(summary.text).size(11.).line_height(22.).color(fg))
                .child(bounds_probe(&self.sr_ui.anchor))
                .tooltip(Tooltip::text(summary.detail))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.show_sr_menu(cx)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_sr_menu(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (kind, position) = self.sr_ui.menu?;
        let (_, language, doc) = self.sr_front(cx)?;
        let (enabled, server, document) = sr_states(language, &doc, cx);
        let summary = summarize(language, enabled, server.as_ref(), document.as_ref());
        let p = theme.palette;
        let readonly = !self.options.source.available();
        let status = server.as_ref().map(|server| server.status);
        let running = enabled && status == Some(SrServerStatus::Running) && document.is_some();
        let editable = running && !readonly;
        let format = document.as_ref().and_then(|document| document.format);
        let note = |text: String, color, top: f32| {
            div().px(px(16.)).pt(px(top)).pb(px(8.)).child(
                paragraph(text)
                    .size(14.)
                    .weight(500.)
                    .line_height(20.)
                    .color(color),
            )
        };
        let waiting = |id: &'static str, text: &'static str| {
            MenuItem::new(id, text).disabled(true).into_any_element()
        };
        let mut items: Vec<AnyElement> = Vec::new();
        let error = self.sr_ui.error.clone();
        let mut paper = menu::paper(theme).id("editor-sr-menu");
        match kind {
            SrMenu::Main => {
                paper = paper.min_w(px(280.)).max_w(px(380.));
                items.push(note(summary.detail, p.text.secondary, 8.).into_any_element());
                if let Some(error) = error {
                    items.push(note(error, p.error.main, 0.).into_any_element());
                }
                if enabled
                    && status == Some(SrServerStatus::Missing)
                    && let Some(server) = &server
                {
                    items.push(
                        MenuItem::new("sr-setup", "Set up checking")
                            .detail(format!(
                                "Download srpls {} (8 MB) from GitHub, then the YANG models this file needs (about {}).",
                                server.server_version,
                                model_download(language)
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sr_setup(language, None, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if enabled
                    && status == Some(SrServerStatus::Running)
                    && let Some(document) = &document
                    && document.models_missing == Some(true)
                    && let Some(version) = document.download_version.clone()
                {
                    items.push(
                        MenuItem::new("sr-models", format!("Download the {version} YANG models"))
                            .detail(format!(
                                "About {} from Nokia's repository on GitHub.",
                                model_download(language)
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sr_setup(language, Some(version.clone()), cx);
                            }))
                            .into_any_element(),
                    );
                }
                let of = |value: Option<&String>| value.cloned().unwrap_or_else(|| "none".into());
                if running && format != Some(SrConfigFormat::Classic) {
                    items.push(
                        MenuItem::new("sr-release", "Check against release…")
                            .detail(of(document.as_ref().and_then(|d| d.version.as_ref())))
                            .disabled(!editable)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sr_open_list(SrMenu::Versions, language, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if running && language == SrLanguageId::Srlinux {
                    items.push(
                        MenuItem::new("sr-platform", "Platform…")
                            .detail(of(document.as_ref().and_then(|d| d.platform.as_ref())))
                            .disabled(!editable)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.sr_open_list(SrMenu::Platforms, language, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if running
                    && let Some(format @ (SrConfigFormat::Brace | SrConfigFormat::Flat)) = format
                {
                    items.push(
                        MenuItem::new(
                            "sr-convert",
                            if format == SrConfigFormat::Brace {
                                "Convert to flat paths"
                            } else {
                                "Convert to braces"
                            },
                        )
                        .disabled(!editable)
                        .on_click(cx.listener(|this, _, window, cx| this.sr_convert(window, cx)))
                        .into_any_element(),
                    );
                }
                if running && format != Some(SrConfigFormat::Classic) {
                    items.push(
                        MenuItem::new("sr-goto-path", "Go to path…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.sr_close_menu(cx);
                                this.sr_open_goto(window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if running && language == SrLanguageId::Sros {
                    items.push(
                        MenuItem::new(
                            "sr-tree",
                            if self.sr_ui.tree_open {
                                "Hide SR Tree"
                            } else {
                                "Show SR Tree"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sr_close_menu(cx);
                            this.show_sr_tree(!this.sr_ui.tree_open, cx);
                        }))
                        .into_any_element(),
                    );
                }
                items.push(menu::menu_divider(theme).into_any_element());
                if enabled
                    && matches!(
                        status,
                        Some(SrServerStatus::Failed | SrServerStatus::Running)
                    )
                {
                    items.push(
                        MenuItem::new("sr-restart", "Restart srpls")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                SrLanguageStore::global(cx)
                                    .update(cx, |store, _| store.restart(language));
                                this.sr_close_menu(cx);
                            }))
                            .into_any_element(),
                    );
                }
                items.push(
                    MenuItem::new("sr-settings", "Settings…")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sr_close_menu(cx);
                            let target =
                                SettingsSection::parse("sidebar").map(|section| SettingsTarget {
                                    section,
                                    item: Some("sr-language".into()),
                                });
                            if let Some(opening) = open_settings_window(target, cx) {
                                opening.detach();
                            }
                        }))
                        .into_any_element(),
                );
            }
            SrMenu::Versions => {
                paper = paper.min_w(px(220.)).max_h(px(420.)).overflow_y_scroll();
                items.push(
                    note(
                        "Writes the release into the first line; releases without models on this computer download when picked."
                            .to_string(),
                        p.text.secondary,
                        8.,
                    )
                    .into_any_element(),
                );
                if let Some(error) = error {
                    items.push(note(error, p.error.main, 0.).into_any_element());
                }
                match &self.sr_ui.versions {
                    None => items.push(waiting("sr-releases-reading", "Reading releases…")),
                    Some(versions)
                        if versions.available.is_empty() && versions.installed.is_empty() =>
                    {
                        items.push(waiting("sr-releases-none", "No releases known: offline?"));
                    }
                    Some(versions) => {
                        let current = document.as_ref().and_then(|d| d.version.clone());
                        for (index, version) in
                            release_choices(&versions.installed, &versions.available)
                                .into_iter()
                                .enumerate()
                        {
                            let mut item = MenuItem::new(
                                ElementId::NamedInteger("sr-release".into(), index as u64),
                                version.clone(),
                            )
                            .selected(current.as_deref() == Some(version.as_str()));
                            if versions.installed.contains(&version) {
                                item = item.detail("on this computer");
                            }
                            items.push(
                                item.on_click(cx.listener(move |this, _, window, cx| {
                                    let version = version.clone();
                                    this.sr_rewrite(
                                        {
                                            let version = version.clone();
                                            |doc| SrLanguageCall::SetVersion { doc, version }
                                        },
                                        Some(version),
                                        window,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                            );
                        }
                    }
                }
            }
            SrMenu::Platforms => {
                paper = paper.min_w(px(220.)).max_h(px(420.)).overflow_y_scroll();
                match &self.sr_ui.platforms {
                    None => items.push(waiting("sr-platforms-reading", "Reading platforms…")),
                    Some(platforms) if platforms.is_empty() => {
                        items.push(waiting("sr-platforms-none", "No platforms known"));
                    }
                    Some(platforms) => {
                        let current = document
                            .as_ref()
                            .and_then(|d| d.platform.as_ref())
                            .map(|platform| platform.to_lowercase());
                        for (index, platform) in platforms.iter().cloned().enumerate() {
                            items.push(
                                MenuItem::new(
                                    ElementId::NamedInteger("sr-platform".into(), index as u64),
                                    platform.clone(),
                                )
                                .selected(
                                    current.as_deref() == Some(platform.to_lowercase().as_str()),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let platform = platform.clone();
                                    this.sr_rewrite(
                                        |doc| SrLanguageCall::SetPlatform { doc, platform },
                                        None,
                                        window,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                            );
                        }
                    }
                }
            }
        }
        let entity = cx.entity().downgrade();
        Some(
            menu::popup_at(
                position,
                muxus_ui::gpui_kit::Anchor::BottomLeft,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| this.sr_close_menu(cx));
                },
                paper.children(items),
            )
            .into_any_element(),
        )
    }

    // --- Go to path ---------------------------------------------------------------------------

    fn sr_open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, _, doc)) = self.sr_front(cx) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        if let Some(goto) = &mut this.sr_ui.goto {
                            goto.problem = None;
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => {
                        // Enter on a path of the list picks it there; this is Enter on
                        // text the list has nothing for, which is gone to as it is typed.
                        let Some(goto) = &mut this.sr_ui.goto else {
                            return;
                        };
                        let typed = goto.input.read(cx).value().to_string();
                        if typed.is_empty() || goto.committed.as_deref() == Some(&typed) {
                            return;
                        }
                        goto.committed = Some(typed);
                        this.sr_goto(None, window, cx);
                    }
                    _ => {}
                },
            );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let ask = SrLanguageStore::global(cx).update(cx, |store, cx| {
            store.ask(&doc, SrLanguageCall::DocumentPaths { doc: doc.clone() }, cx)
        });
        cx.spawn(async move |this, cx| {
            let paths = goto_path::unique_paths(ask.await);
            let _ = this.update(cx, |this, cx| {
                if let Some(goto) = &mut this.sr_ui.goto {
                    goto.paths = Some(paths);
                    cx.notify();
                }
            });
        })
        .detach();
        self.sr_ui.goto = Some(GotoPath {
            path,
            doc,
            input,
            paths: None,
            problem: None,
            committed: None,
            _events: events,
        });
        cx.notify();
    }

    fn sr_close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(goto) = self.sr_ui.goto.take()
            && let Some(document) = self.documents.get(&goto.path)
        {
            document
                .editor
                .update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
    }

    /// Go to a path of the list, or to what was typed: a path the file has in full, else
    /// the nearest configured part srpls finds.
    fn sr_goto(&mut self, pick: Option<PathEntry>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(goto) = &self.sr_ui.goto else {
            return;
        };
        let typed = goto.input.read(cx).value().to_string();
        let known = pick
            .or_else(|| goto_path::known(goto.paths.as_deref().unwrap_or(&[]), &typed).cloned());
        let (path, doc) = (goto.path.clone(), goto.doc.clone());
        if let Some(entry) = known {
            self.sr_ui.goto = None;
            self.sr_reveal_line(&path, entry.line, window, cx);
            cx.notify();
            return;
        }
        let typed = typed.trim().to_string();
        if typed.is_empty() {
            return;
        }
        let call = SrLanguageStore::global(cx).update(cx, |store, cx| {
            store.call_about(
                &doc,
                SrLanguageCall::GotoPath {
                    doc: doc.clone(),
                    path: typed,
                },
                cx,
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let answer = call.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let problem = match answer {
                    Ok(answer) => match goto_path::found_line(&answer) {
                        Some(line) => {
                            this.sr_ui.goto = None;
                            this.sr_reveal_line(&path, line, window, cx);
                            None
                        }
                        None => Some("No such path in this file.".to_string()),
                    },
                    Err(message) => Some(message),
                };
                if let Some(goto) = &mut this.sr_ui.goto {
                    goto.problem = problem;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Go to path as it stands, for tests: the paths its list offers for what is typed,
    /// and what it says is wrong.
    pub fn sr_goto_state(&self, cx: &App) -> Option<(Vec<String>, Option<String>)> {
        let goto = self.sr_ui.goto.as_ref()?;
        let typed = goto.input.read(cx).value().to_string();
        let paths = goto_path::matching(goto.paths.as_deref().unwrap_or(&[]), &typed)
            .into_iter()
            .map(|entry| entry.path.clone())
            .collect();
        Some((paths, goto.problem.clone()))
    }

    pub(super) fn render_sr_goto(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let goto = self.sr_ui.goto.as_ref()?;
        let p = theme.palette;
        let typed = goto.input.read(cx).value().to_string();
        // The first paths that hold what is typed (`createFilterOptions` with a limit).
        let options: Vec<AutocompleteOption> =
            goto_path::matching(goto.paths.as_deref().unwrap_or(&[]), &typed)
                .into_iter()
                .map(|entry| {
                    AutocompleteOption::new(entry.path.clone()).value(entry.line.to_string())
                })
                .collect();
        let picked = cx.entity().downgrade();
        let field =
            Autocomplete::new(
                "sr-goto-autocomplete",
                &goto.input,
                FormField::input("sr-goto-path", &goto.input)
                    .label("Path")
                    .placeholder(r#"/configure router "Base" interface "system""#)
                    .error(goto.problem.is_some())
                    .helper(goto.problem.clone().unwrap_or_else(|| " ".to_string())),
                options,
            )
            .free_solo()
            .auto_highlight()
            .open_on_focus()
            .unfiltered()
            .loading(goto.paths.is_none())
            // The path in the editor's type, and the line it is on.
            .render_option(|option, theme| {
                let ink = theme.palette.text.primary;
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(mono(
                        option.label.clone(),
                        12.,
                        18.,
                        ink,
                    )))
                    .child(
                        div().ml(px(12.)).opacity(0.6).child(
                            label(option.value.parse::<i64>().map_or_else(
                                |_| option.value.clone(),
                                |line| (line + 1).to_string(),
                            ))
                            .size(12.)
                            .line_height(18.)
                            .color(ink)
                            .no_truncate(),
                        ),
                    )
                    .into_any_element()
            })
            .on_pick(move |option, window, cx| {
                let entry = PathEntry {
                    line: option.value.parse().unwrap_or(0),
                    path: option.label.to_string(),
                };
                let _ = picked.update(cx, |this, cx| this.sr_goto(Some(entry), window, cx));
            });
        let dialog = Dialog::new()
            .title("Go to path")
            .max_width(DialogWidth::Sm)
            .full_width()
            .on_close({
                let this = cx.entity().downgrade();
                move |window, cx| {
                    let _ = this.update(cx, |this, cx| this.sr_close_goto(window, cx));
                }
            })
            .content(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div().mb(px(12.)).child(
                            paragraph(
                                "Type a path as a flat line writes it. The nearest configured part is shown when the whole path is not.",
                            )
                            .size(14.)
                            .line_height(20.)
                            .color(p.text.secondary),
                        ),
                    )
                    .child(field),
            )
            .action(
                Button::new("sr-goto-cancel", "Cancel").on_click(cx.listener(
                    |this, _, window, cx| this.sr_close_goto(window, cx),
                )),
            )
            .action(
                Button::new("sr-goto-go", "Go")
                    .contained()
                    .disabled(typed.trim().is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.sr_goto(None, window, cx))),
            );
        // Over the whole window, as a dialog of MUI is, wherever the editor sits in it.
        Some(window_layer(window, DIALOG_LAYER, dialog))
    }

    // --- the SR Tree --------------------------------------------------------------------------

    /// The tree is of the file in front: another file in front is read anew.
    pub(super) fn sr_follow(&mut self, cx: &mut Context<Self>) {
        if !self.sr_ui.tree_open {
            return;
        }
        let front = self
            .sr_front(cx)
            .filter(|(_, language, _)| *language == SrLanguageId::Sros)
            .map(|(_, _, doc)| doc);
        if self.sr_ui.tree.as_ref().map(|tree| &tree.doc) != front.as_ref() {
            self.sr_tree_load(Duration::ZERO, cx);
        }
    }

    fn sr_tree_load(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let front = self
            .sr_front(cx)
            .filter(|(_, language, _)| *language == SrLanguageId::Sros);
        let Some((_, _, doc)) = front else {
            self.sr_ui.tree = None;
            return;
        };
        if self.sr_ui.tree.as_ref().is_none_or(|tree| tree.doc != doc) {
            self.sr_ui.tree = Some(TreeState {
                doc: doc.clone(),
                nodes: None,
                problem: None,
                collapsed: HashSet::new(),
                _load: None,
            });
        }
        let store = SrLanguageStore::global(cx);
        let watched = doc.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let call = cx.update(|cx| {
                store.update(cx, |store, cx| {
                    store.call_about(
                        &watched,
                        SrLanguageCall::Inventory {
                            doc: watched.clone(),
                        },
                        cx,
                    )
                })
            });
            let answer = call.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(tree) = this.sr_ui.tree.as_mut().filter(|tree| tree.doc == watched) {
                    match answer {
                        Ok(answer) => {
                            tree.nodes = Some(tree::nodes_of(answer));
                            tree.problem = None;
                        }
                        Err(message) => tree.problem = Some(message),
                    }
                    cx.notify();
                }
            });
        });
        if let Some(tree) = &mut self.sr_ui.tree {
            tree._load = Some(task);
        }
    }

    pub(super) fn render_sr_tree(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.sr_ui.tree_open {
            return None;
        }
        let (path, language, _) = self.sr_front(cx)?;
        if language != SrLanguageId::Sros {
            return None;
        }
        let p = theme.palette;
        let (fg, hover, border) = (p.text.secondary, p.action.hover, p.divider);
        let text = |value: String| label(value).size(12.).line_height(22.).color(fg);
        let note = |value: &str| {
            div().mx(px(10.)).my(px(8.)).opacity(0.75).child(
                paragraph(value.to_string())
                    .size(12.)
                    .line_height(17.)
                    .color(fg),
            )
        };
        let header = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .pl(px(10.))
            .pr(px(4.))
            .border_b_1()
            .border_color(border)
            .child(label("SR Tree").size(12.).weight(550.).color(fg))
            .child(
                div()
                    .id("sr-tree-close")
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(Tooltip::text("Close the SR Tree"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sr_ui.tree_open = false;
                        this.sr_ui.tree = None;
                        cx.notify();
                    }))
                    .child(
                        label("✕")
                            .size(11.)
                            .line_height(22.)
                            .color(fg)
                            .no_truncate(),
                    ),
            );
        let mut body = div()
            .id("sr-tree-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(4.))
            .flex()
            .flex_col();
        let tree_state = self.sr_ui.tree.as_ref();
        let problem = tree_state.and_then(|tree| tree.problem.clone());
        let nodes = tree_state.and_then(|tree| tree.nodes.as_ref());
        if let Some(problem) = &problem {
            body = body.child(note(problem));
        }
        match nodes {
            None if problem.is_none() => body = body.child(note("Reading the config…")),
            Some(nodes) if nodes.is_empty() => body = body.child(note("Nothing configured yet.")),
            _ => {}
        }
        if let (Some(nodes), Some(tree_state)) = (nodes, tree_state) {
            for (index, row) in tree::rows(nodes, &tree_state.collapsed)
                .into_iter()
                .take(TREE_ROWS)
                .enumerate()
            {
                let (toggled, opened) = (row.path.clone(), row.path.clone());
                let (line, has_children, target) = (row.line, row.has_children, path.clone());
                let mut twisty = div()
                    .id(ElementId::NamedInteger(
                        "sr-tree-twisty".into(),
                        index as u64,
                    ))
                    .w(px(14.))
                    .flex_none()
                    .flex()
                    .justify_center();
                if has_children {
                    twisty = twisty
                        .cursor_pointer()
                        .child(
                            label(if row.expanded { "▾" } else { "▸" })
                                .size(10.)
                                .line_height(22.)
                                .color(fg)
                                .no_truncate(),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sr_tree_toggle(&toggled, cx);
                        }));
                }
                let mut main = div()
                    .id(ElementId::NamedInteger("sr-tree-row".into(), index as u64))
                    .flex_1()
                    .min_w_0()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(2.))
                    .cursor_pointer()
                    .tooltip(Tooltip::text(row.tooltip.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if line >= 0 {
                            this.sr_reveal_line(&target, line, window, cx);
                        } else if has_children {
                            this.sr_tree_toggle(&opened, cx);
                        }
                    }));
                if let Some(state) = row.state {
                    main = main.child(div().size(px(7.)).flex_none().rounded_full().bg(
                        theme.status_text_color(if state == SrInventoryState::Up {
                            Status::Success
                        } else {
                            Status::Error
                        }),
                    ));
                }
                main = main.child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .child(text(row.label.clone())),
                );
                if let Some(detail) = row.detail.clone() {
                    main = main.child(div().min_w_0().opacity(0.6).child(text(detail)));
                }
                body = body.child(
                    div()
                        .h(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .pl(px(6. + row.depth as f32 * 12.))
                        .pr(px(8.))
                        .hover(move |s| s.bg(hover))
                        .child(twisty)
                        .child(main),
                );
            }
        }
        Some(
            div()
                .w(px(280.))
                .min_w(px(200.))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(border)
                .bg(p.sidebar)
                .font_family(fonts::UI)
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }

    fn sr_tree_toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(tree) = &mut self.sr_ui.tree
            && !tree.collapsed.remove(path)
        {
            tree.collapsed.insert(path.to_string());
        }
        cx.notify();
    }
}
