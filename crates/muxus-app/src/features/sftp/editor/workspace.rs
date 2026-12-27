//! `client/src/components/RemoteEditorWorkspace.tsx` with the editor of
//! `MonacoTextEditor.tsx`: a multi-file workspace attached to one terminal
//! session (or an SFTP window). With a terminal entry, the file strip leads
//! with that session's terminal and stays above it while the terminal is
//! shown; the files stay open behind it so their undo history survives.
//!
//! Monaco is replaced by gpui-component's code editor (tree-sitter
//! highlighting); the chrome around it (file strip, header, conflict alert,
//! status bar) and the save, dirty and conflict handling are the client's.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use muxus_core::api::{EditorFileResponse, EditorFileSaveRequest, EditorFileSaveResponse};
use muxus_session::ApiError;
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::{
    DiagnosticColors, Editor, EditorState, Input, InputEditorStyle, InputEditsEvent, InputEvent,
    InputState, Position, RopeExt as _, TabSize,
};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, AsyncWindowContext, Bounds, ClickEvent, Context, Edges, ElementId,
    Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    ModifiersChangedEvent, MouseButton, MouseMoveEvent, ParentElement, Pixels, Point, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div,
    px, relative,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::{Button, ButtonColor, IconButton, Tooltip};

use super::super::dialogs::{ConfirmOptions, DialogQueue, QueueOf, UnsavedFileChoice};
use super::super::format::base_name;
use super::super::icons::file_type_icon;
use super::super::services::{notify, notify_error, services};
use super::features::DocumentFeatures;
use super::files::read_editor_file;
use super::foreign::{
    ForeignTab, ForeignTabHost, ForeignTabKind, ForeignTabLabel, ForeignTabRequest, kind_for,
    kind_for_refused,
};
use super::formatting::format_document;
use super::general_text::remote_editor_highlighters;
use super::goto_line::{GotoTarget, parse_position};
use super::language::{
    GENERAL_TEXT_LANGUAGE_ID, header_language_label, highlighter_language, is_sr_language,
    language_for_path, language_label, language_options,
};
use super::markers::Severity;
use super::minimap::{MinimapFrame, SharedMinimap, minimap_layer};
use super::overlays::{
    EditorFrame, RULER_WIDTH, box_probe, char_width, content_left, gutter_layer, hint_layer,
    under_text_layer,
};
use super::problem_widget::{WidgetActions, WidgetPlace, render_problem_widget};
use super::registry::{
    Answer, Questions, RemoteEditorHandle, RemoteEditorRegistration, SaveFile, UnsavedFile,
    WindowKey, confirm_unsaved_file, note_unsaved_files, register_remote_editor_in,
    save_before_closing,
};
use super::tabs::{EditorPosition, EditorTabs};
use crate::util::code_editor::{HighlighterProbe, MAX_HIGHLIGHT_BYTES, SharedProbe};
use muxus_ui::syntax::MonacoColors;
use muxus_ui::widgets::progress::CircularProgress;

/// Where the files live (`sourceKind`, with the SFTP connection).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EditorSource {
    /// The local machine (`/api/local-files`).
    Local,
    /// An SSH connection; `None` while the session is disconnected.
    Sftp(Option<String>),
}

impl EditorSource {
    fn available(&self) -> bool {
        match self {
            EditorSource::Local => true,
            EditorSource::Sftp(conn) => conn.is_some(),
        }
    }

    fn local(&self) -> bool {
        *self == EditorSource::Local
    }
}

/// The front file's problem count (errors, warnings) and the problem F8's widget shows (its
/// number from 1 and its start), as [`RemoteEditorWorkspace::problems`] reports them.
pub type ProblemsInFront = ((usize, usize), Option<(usize, usize)>);

/// What the workspace asks of the tab that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteEditorEvent {
    /// Bring this file to the front (`onActivate`).
    Activate(String),
    /// Keep the file that is only being looked at: it was changed, or its tab double-clicked
    /// (`onKeep`).
    Keep(String),
    /// The file was closed (`onClose`); the tab drops it from its list.
    Close(String),
    /// Open another file beside the ones that are open (`openEditor(tabId, path)`), as a
    /// comparison does for the file it compares.
    Open(String),
    /// Show the session's terminal (`onShowTerminal`).
    ShowTerminal,
}

/// How the workspace is shown.
#[derive(Clone, Debug)]
pub struct RemoteEditorOptions {
    /// The tab (or window) the workspace belongs to; the close-file chord and
    /// tab closing find it by this.
    pub tab_id: String,
    pub source: EditorSource,
    pub paths: Vec<String>,
    pub active_path: Option<String>,
    /// Where the cursor goes in the file in front once it is loaded (`position`).
    pub position: Option<EditorPosition>,
    /// The file that is only being looked at: its tab goes to the next file opened that way
    /// (`previewPath`).
    pub preview_path: Option<String>,
    /// The workspace is in front of the focused pane, so it takes focus.
    pub active: bool,
    pub terminal_shown: bool,
    /// Lead the strip with the session's terminal (`onShowTerminal`).
    pub terminal_entry: bool,
    /// The chord that toggles between terminal and editor, for the tooltip.
    pub terminal_chord: Option<String>,
    /// What the strip calls the entry that leads it, where that is not a terminal
    /// (`paneLabel`: a tool tab's title).
    pub pane_label: Option<String>,
}

impl RemoteEditorOptions {
    pub fn new(tab_id: impl Into<String>, source: EditorSource) -> Self {
        Self {
            tab_id: tab_id.into(),
            source,
            paths: Vec::new(),
            active_path: None,
            position: None,
            preview_path: None,
            active: false,
            terminal_shown: false,
            terminal_entry: false,
            terminal_chord: None,
            pane_label: None,
        }
    }
}

/// `EditorDocument`: the text lives in the editor state.
struct Document {
    editor: Entity<EditorState>,
    saved_content: String,
    mtime_ms: Option<i64>,
    /// The file's contents reached the editor at least once.
    loaded: bool,
    loading: bool,
    saving: bool,
    conflict: bool,
    error: Option<String>,
    dirty: bool,
    tab_size: usize,
    hard_tabs: bool,
    crlf: bool,
    wrap: bool,
    /// The window theme and grammar the editor was last styled for.
    styled: Option<(muxus_ui::theme::ThemeId, &'static str)>,
    /// Links, highlights and problems (Monaco's language features).
    features: DocumentFeatures,
    /// The minimap's hover, drag and drawn lines, and its width as the last frame laid it out.
    minimap: SharedMinimap,
    minimap_room: Rc<Cell<f32>>,
    /// Where the editor's box was in the window when it was last drawn.
    text_box: Rc<Cell<Bounds<Pixels>>>,
    /// A later look at a large text after typing pauses.
    analysis: Option<Task<()>>,
    /// The file as its language server knows it, while it is a Nokia SR config.
    sr: Option<Rc<crate::features::sr_language::providers::SrDocument>>,
    /// The file's outline, when a language server gives one.
    outline: Option<Rc<Vec<super::outline::Symbol>>>,
    /// The blocks sticky scroll goes by, as last built.
    sticky_model: RefCell<Option<structure::StickyModel>>,
    /// The snippet whose stops the keys walk.
    snippet: Option<suggesting::SnippetMode>,
    _events: Subscription,
}

impl Document {
    /// Whether the editor holds the file's contents, so saving cannot replace the file with
    /// an empty or stale text after a load failed.
    fn savable(&self) -> bool {
        savable(self.loaded, self.loading, self.error.as_deref())
    }
}

fn savable(loaded: bool, loading: bool, error: Option<&str>) -> bool {
    loaded && !loading && error.is_none()
}

/// The text as it goes to the file: the editor inserts `\n` for Enter and pastes, so every
/// line ends the way the document's line-ending setting says (Monaco's end-of-line sequence).
fn with_line_endings(text: &str, crlf: bool) -> String {
    let lf = text.replace("\r\n", "\n");
    if crlf { lf.replace('\n', "\r\n") } else { lf }
}

/// Monaco's quick input as it is drawn over the editor: the field, and under it what the
/// field's text leads to. Nothing under it hears the mouse.
fn quick_input(
    colors: &MonacoColors,
    input: &Entity<InputState>,
    body: AnyElement,
) -> impl IntoElement + use<> {
    div()
        .w(relative(0.62))
        .max_w(px(600.))
        .p(px(6.))
        .flex()
        .flex_col()
        .gap(px(4.))
        .rounded(px(6.))
        .occlude()
        .bg(colors.quick_input_background)
        .shadow(vec![muxus_ui::gpui_kit::BoxShadow {
            color: colors.widget_shadow,
            offset: muxus_ui::gpui_kit::point(px(0.), px(0.)),
            blur_radius: px(8.),
            spread_radius: px(2.),
            inset: false,
        }])
        .font_family(fonts::UI)
        .text_size(px(13.))
        .text_color(colors.quick_input_foreground)
        .child(
            div()
                .h(px(26.))
                .px(px(4.))
                .flex()
                .items_center()
                .rounded(px(2.))
                .border_1()
                .border_color(colors.quick_input_border)
                .bg(colors.quick_input_field)
                .child(div().flex_1().min_w_0().child(Input::new(input))),
        )
        .child(body)
}

/// Go to Line as it lies over an editor, at the top in the middle: the field, and under it
/// what the position typed leads to.
pub(crate) fn goto_line_box(
    colors: &MonacoColors,
    input: &Entity<InputState>,
    leads_to: String,
) -> AnyElement {
    let row = div()
        .h(px(22.))
        .px(px(11.))
        .flex()
        .items_center()
        .rounded(px(3.))
        .bg(colors.quick_input_focus)
        .child(
            label(leads_to)
                .size(13.)
                .line_height(22.)
                .color(colors.quick_input_focus_ink),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(quick_input(colors, input, row.into_any_element()))
        .into_any_element()
}

/// Go to Line, open over the editor (Monaco's quick input).
struct GotoLine {
    path: String,
    input: Entity<InputState>,
    target: GotoTarget,
    /// Where the editor was scrolled, for Escape.
    scroll_before: Point<Pixels>,
    _events: Subscription,
}

mod hovering;
mod suggesting;
pub use suggesting::SuggestView;
mod sr;
mod structure;
mod symbols;

/// The paddings the editor is given (Monaco's 12px above and below, the gutter's start).
const EDITOR_PADDING_TOP: f32 = 11.;
const EDITOR_PADDING_BOTTOM: f32 = 12.;
const EDITOR_PADDING_LEFT: f32 = 34.;
/// Larger texts are looked at again only after typing pauses this long.
const ANALYSIS_DELAY: Duration = Duration::from_millis(300);
const ANALYSIS_IMMEDIATE_BYTES: usize = 256 * 1024;
/// Frames the place a link named waits for the editor to be drawn before centering it is
/// given up.
const REVEAL_FRAMES: u8 = 3;

/// What the registry asks, answered from the workspace.
struct Handle {
    /// The edited files, in the strip's order, as of the last change.
    unsaved: RefCell<Vec<UnsavedFile>>,
    file_in_front: std::cell::Cell<bool>,
    close: async_channel::Sender<()>,
    /// Resolves once the workspace's own questions are answered.
    answered: Box<dyn Fn() -> Answer<()>>,
}

impl RemoteEditorHandle for Handle {
    fn unsaved(&self) -> Vec<UnsavedFile> {
        self.unsaved.borrow().clone()
    }

    fn questions_answered(&self) -> Answer<()> {
        (self.answered)()
    }

    fn close_active(&self) -> bool {
        if !self.file_in_front.get() {
            return false;
        }
        let _ = self.close.try_send(());
        true
    }
}

/// The workspace's own questions, asked over the editor (`state/dialogs.ts` for one file).
struct OwnQuestions {
    workspace: WeakEntity<RemoteEditorWorkspace>,
    cx: AsyncWindowContext,
}

impl Questions for OwnQuestions {
    fn choose_unsaved_file(&self, name: &str) -> Answer<Option<UnsavedFileChoice>> {
        let asked = self
            .workspace
            .update_in(&mut self.cx.clone(), |workspace, window, cx| {
                workspace.dialogs.choose_unsaved_file(name, window, cx)
            });
        match asked {
            Ok(answer) => Box::pin(answer),
            Err(_) => Box::pin(async { None }),
        }
    }

    fn confirm(&self, options: ConfirmOptions) -> Answer<bool> {
        let asked = self
            .workspace
            .update_in(&mut self.cx.clone(), |workspace, window, cx| {
                workspace.dialogs.confirm(options, window, cx)
            });
        match asked {
            Ok(answer) => Box::pin(async move { answer.await.confirmed }),
            Err(_) => Box::pin(async { false }),
        }
    }

    fn answered(&self) -> Answer<()> {
        match self.workspace.update(&mut self.cx.clone(), |workspace, _| {
            workspace.dialogs.answered()
        }) {
            Ok(answered) => Box::pin(answered),
            Err(_) => Box::pin(async {}),
        }
    }
}

/// Tells the desktop shell that the tab has no unsaved file left once its editor is gone.
struct UnsavedNote {
    tab_id: String,
    window: WindowKey,
}

impl Drop for UnsavedNote {
    fn drop(&mut self) {
        note_unsaved_files(&self.tab_id, Some(self.window), false);
    }
}

/// A tab that is not a file's text, open.
struct OpenForeign {
    kind: Rc<dyn ForeignTabKind>,
    tab: ForeignTab,
}

fn folder_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(end) => path[..end].to_string(),
    }
}

/// A status bar picker that is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StatusMenu {
    Indentation,
    LineEnding,
    Language,
}

/// The workspace.
pub struct RemoteEditorWorkspace {
    options: RemoteEditorOptions,
    documents: HashMap<String, Document>,
    language_overrides: HashMap<String, String>,
    dialogs: DialogQueue,
    handle: Rc<Handle>,
    _registration: RemoteEditorRegistration,
    _unsaved_note: UnsavedNote,
    this: WeakEntity<Self>,
    async_cx: AsyncWindowContext,
    window_key: WindowKey,
    /// The tabs that are not text, by their strip entry.
    foreign: HashMap<String, OpenForeign>,
    /// Files that would be shown as themselves, opened as text all the same (`asText`).
    as_text: HashSet<String>,
    /// Waiting for a save that is on its way to end.
    save_waits: Vec<async_channel::Sender<()>>,
    /// The place a link named, until the file it is in is loaded and in front.
    reveal: Option<(String, EditorPosition)>,
    /// The line of that place, until the editor was drawn and has a height to center it in:
    /// the file, the line from 0 and the frames waited so far.
    center: Option<(String, usize, u8)>,
    /// `Ctrl/Cmd+K` was pressed; the next key may finish the chord.
    chord_started: Option<Instant>,
    status_menu: Option<(StatusMenu, Point<Pixels>)>,
    /// The Nokia SR item of the status bar: its menus, Go to path and the SR Tree.
    sr_ui: sr::SrUi,
    _sr_events: Subscription,
    select_widths: Option<SelectWidths>,
    focus: FocusHandle,
    loads: HashMap<String, Task<()>>,
    /// The file the editor last took the keyboard for while in front.
    focused_for: Option<String>,
    goto: Option<GotoLine>,
    goto_symbol: Option<symbols::GotoSymbol>,
    /// What the pointer rests on, and the hover telling of it.
    hovering: hovering::Hovering,
    /// The suggestions of the file in front.
    suggesting: suggesting::Suggesting,
    sticky_ui: structure::StickyUi,
    _closer: Task<()>,
}

impl EventEmitter<RemoteEditorEvent> for RemoteEditorWorkspace {}

impl Focusable for RemoteEditorWorkspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

const QUEUE: QueueOf<RemoteEditorWorkspace> = |workspace| &mut workspace.dialogs;

/// `editorFileUrl`'s two sources.
pub(super) async fn read_file(
    backend: &muxus_session::Backend,
    source: &EditorSource,
    path: &str,
) -> Result<EditorFileResponse, ApiError> {
    match source {
        EditorSource::Local => backend.read_local_file(path).await,
        EditorSource::Sftp(Some(conn)) => backend.sftp_read_file(conn, path).await,
        EditorSource::Sftp(None) => Err(ApiError::new(
            0,
            "The SSH session is disconnected. Reconnect to load this file.",
        )),
    }
}

async fn save_file(
    backend: &muxus_session::Backend,
    source: &EditorSource,
    path: &str,
    request: EditorFileSaveRequest,
) -> Result<EditorFileSaveResponse, ApiError> {
    match source {
        EditorSource::Local => backend.save_local_file(path, request).await,
        EditorSource::Sftp(Some(conn)) => backend.sftp_save_file(conn, path, request).await,
        EditorSource::Sftp(None) => Err(ApiError::new(
            0,
            "The SSH session is disconnected. Reconnect to save this file.",
        )),
    }
}

fn is_conflict(error: &ApiError) -> bool {
    error.status == 409
        && matches!(
            error.code.as_deref(),
            Some("SFTP_FILE_CHANGED" | "LOCAL_FILE_CHANGED")
        )
}

/// Once no save of the file is on its way, write what it has left to save (`settledDirty`,
/// `saveBeforeClosing`). False when that did not work or more was typed meanwhile: the file
/// is then in front.
async fn save_to_close(
    workspace: WeakEntity<RemoteEditorWorkspace>,
    mut cx: AsyncWindowContext,
    path: String,
) -> bool {
    loop {
        let saving = workspace.update(&mut cx, |workspace, _| {
            workspace
                .documents
                .get(&path)
                .is_some_and(|doc| doc.saving)
                .then(|| {
                    let (done, wait) = async_channel::bounded(1);
                    workspace.save_waits.push(done);
                    wait
                })
        });
        match saving {
            Ok(Some(wait)) => {
                let _ = wait.recv().await;
            }
            Ok(None) => break,
            Err(_) => return false,
        }
    }
    let dirty = workspace
        .read_with(&cx, |workspace, _| {
            workspace.documents.get(&path).is_some_and(|doc| doc.dirty)
        })
        .unwrap_or(false);
    if !dirty {
        return true;
    }
    let text = {
        let (workspace, cx, path) = (workspace.clone(), cx.clone(), path.clone());
        move || {
            workspace
                .read_with(&cx, |workspace, cx| {
                    workspace
                        .documents
                        .get(&path)
                        .map(|doc| doc.editor.read(cx).value().to_string())
                })
                .ok()
                .flatten()
        }
    };
    let save = {
        let (workspace, mut cx, path) = (workspace.clone(), cx.clone(), path.clone());
        move || -> Answer<bool> {
            let saving = workspace
                .update(&mut cx, |workspace, cx| {
                    workspace.save(path, false, true, cx)
                })
                .ok()
                .flatten();
            Box::pin(async move {
                match saving {
                    Some(saving) => saving.await,
                    None => false,
                }
            })
        }
    };
    let saved = save_before_closing(text, save).await;
    if !saved {
        let _ = workspace.update_in(&mut cx, |workspace, window, cx| {
            if workspace.options.paths.contains(&path) {
                workspace.activate(path, window, cx);
            }
        });
    }
    saved
}

impl RemoteEditorWorkspace {
    pub fn new(options: RemoteEditorOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (close_tx, close_rx) = async_channel::unbounded::<()>();
        let this = cx.weak_entity();
        let async_cx = window.to_async(cx);
        let window_key = window.window_handle().window_id().as_u64();
        let own_questions = (this.clone(), async_cx.clone());
        let handle = Rc::new(Handle {
            unsaved: RefCell::new(Vec::new()),
            file_in_front: std::cell::Cell::new(false),
            close: close_tx,
            answered: Box::new(move || {
                OwnQuestions {
                    workspace: own_questions.0.clone(),
                    cx: own_questions.1.clone(),
                }
                .answered()
            }),
        });
        let registration =
            register_remote_editor_in(Some(window_key), &options.tab_id, handle.clone());
        let reveal = options
            .position
            .zip(options.active_path.clone())
            .map(|(position, path)| (path, position));
        let closer = cx.spawn_in(window, async move |this, cx| {
            while close_rx.recv().await.is_ok() {
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(path) = this.options.active_path.clone()
                        && !this.options.terminal_shown
                    {
                        this.close(path, window, cx);
                    }
                });
            }
        });
        let unsaved_note = UnsavedNote {
            tab_id: options.tab_id.clone(),
            window: window_key,
        };
        let sr_store = crate::features::sr_language::connection::SrLanguageStore::global(cx);
        let sr_events = cx.subscribe(&sr_store, |this, _, event, cx| this.sr_event(event, cx));
        if let Some(prefs) = crate::features::settings::SettingsPrefs::global(cx) {
            cx.observe(&prefs, |this, _, cx| this.sr_setting_changed(cx))
                .detach();
        }
        cx.on_release(|this, cx| {
            for document in this.documents.values() {
                Self::forget_sr(document, cx);
            }
        })
        .detach();
        let mut workspace = Self {
            options,
            documents: HashMap::new(),
            language_overrides: HashMap::new(),
            dialogs: DialogQueue::new(),
            handle,
            _registration: registration,
            _unsaved_note: unsaved_note,
            this,
            async_cx,
            window_key,
            foreign: HashMap::new(),
            as_text: HashSet::new(),
            save_waits: Vec::new(),
            reveal,
            center: None,
            chord_started: None,
            status_menu: None,
            sr_ui: sr::SrUi::default(),
            _sr_events: sr_events,
            select_widths: None,
            focus: cx.focus_handle(),
            loads: HashMap::new(),
            focused_for: None,
            goto: None,
            goto_symbol: None,
            hovering: hovering::Hovering::default(),
            suggesting: suggesting::Suggesting::default(),
            sticky_ui: structure::StickyUi::default(),
            _closer: closer,
        };
        workspace.sync(window, cx);
        workspace
    }

    /// The tab's files changed (`paths`, `activePath`).
    pub fn set_paths(
        &mut self,
        paths: Vec<String>,
        active_path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.options.paths = paths;
        self.options.active_path = active_path;
        // A file whose tab another one took over is let go like one that was closed.
        let open: HashSet<&String> = self.options.paths.iter().collect();
        self.documents.retain(|path, _| open.contains(path));
        self.foreign.retain(|path, _| open.contains(path));
        self.as_text.retain(|path| open.contains(path));
        self.language_overrides
            .retain(|path, _| open.contains(path));
        self.loads.retain(|path, _| open.contains(path));
        if self
            .options
            .preview_path
            .as_ref()
            .is_some_and(|path| !open.contains(path))
        {
            self.options.preview_path = None;
        }
        if self
            .reveal
            .as_ref()
            .is_some_and(|(path, _)| !open.contains(path))
        {
            self.reveal = None;
        }
        self.sync(window, cx);
        cx.notify();
    }

    /// The file that is only being looked at (`previewPath`).
    pub fn set_preview_path(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        if self.options.preview_path != path {
            self.options.preview_path = path;
            // One with changes is kept all the same.
            self.unsaved_changed(cx);
            cx.notify();
        }
    }

    pub fn preview_path(&self) -> Option<&str> {
        self.options.preview_path.as_deref()
    }

    /// What the strip calls the entry that leads it (`paneLabel`).
    pub fn set_pane_label(&mut self, label: Option<String>, cx: &mut Context<Self>) {
        if self.options.pane_label != label {
            self.options.pane_label = label;
            cx.notify();
        }
    }

    /// A link named a place in `path` (`position`): the cursor goes there, in the middle of
    /// the view, once the file is loaded and in front. Once per call, as the client jumps once
    /// per link; bringing another file or the terminal to the front forgets it.
    pub fn reveal(&mut self, path: &str, position: EditorPosition, cx: &mut Context<Self>) {
        self.reveal = Some((path.to_string(), position));
        cx.notify();
    }

    pub fn set_terminal_shown(&mut self, shown: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.options.terminal_shown = shown;
        self.sync(window, cx);
        cx.notify();
    }

    pub fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.options.active = active;
        self.sync(window, cx);
        cx.notify();
    }

    /// The SSH session reconnected (new connection) or went away.
    pub fn set_source(&mut self, source: EditorSource, cx: &mut Context<Self>) {
        self.options.source = source;
        let readonly = !self.options.source.available();
        for document in self.documents.values() {
            document
                .editor
                .update(cx, |state, cx| state.set_readonly(readonly, cx));
        }
        // Whether the edited files can be written changed with it.
        self.unsaved_changed(cx);
        cx.notify();
    }

    pub fn paths(&self) -> &[String] {
        &self.options.paths
    }

    pub fn active_path(&self) -> Option<&str> {
        self.options.active_path.as_deref()
    }

    /// The file in front's problems (errors, warnings) and, while F8's widget is open, the
    /// problem it shows (its number from 1, and its start).
    pub fn problems(&self) -> Option<ProblemsInFront> {
        let document = self.documents.get(self.options.active_path.as_ref()?)?;
        let widget = document
            .features
            .widget()
            .map(|widget| (widget.number, widget.marker.range.start));
        Some((document.features.problem_counts(), widget))
    }

    /// What marks the text of the file in front: each problem and hint with the bytes its
    /// squiggle or dots are under, in the order F8 goes (hints, which it skips, last).
    pub fn problem_marks(&self) -> Vec<(Severity, Range<usize>)> {
        self.front_document()
            .map(|document| document.features.marks())
            .unwrap_or_default()
    }

    /// What the hover over the text says, line for line: its problems, then what the
    /// language server told.
    pub fn hover_lines(&self) -> Option<Vec<String>> {
        let content = self.hovering.shown()?;
        let mut lines: Vec<String> = content
            .markers
            .iter()
            .map(|marker| marker.message.to_string())
            .collect();
        lines.extend(content.markdown.as_ref().map(ToString::to_string));
        Some(lines)
    }

    /// Where bytes of the file in front are drawn in the window, when they are on screen.
    pub fn text_bounds(&self, range: Range<usize>, cx: &App) -> Option<Bounds<Pixels>> {
        self.front_document()?
            .editor
            .read(cx)
            .range_to_bounds(&range)
    }

    fn front_document(&self) -> Option<&Document> {
        self.documents.get(self.options.active_path.as_ref()?)
    }

    /// The lines of the file in front that fold, each with the last line it hides.
    pub fn folds(&self, cx: &App) -> Vec<(usize, usize)> {
        self.front_document()
            .map(|document| {
                let state = document.editor.read(cx);
                // The editor hides the lines between a candidate's two ends.
                state
                    .fold_candidates()
                    .iter()
                    .map(|fold| (fold.start_line, fold.end_line - 1))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Fold or unfold the block that starts on `line` of the file in front, as a click on
    /// its chevron does.
    pub fn set_folded(&mut self, line: usize, folded: bool, cx: &mut Context<Self>) {
        if let Some(document) = self.front_document() {
            document.editor.update(cx, |state, cx| {
                state.set_folded(line, folded, cx);
            });
        }
    }

    /// The lines of the file in front that folds hide.
    pub fn hidden_lines(&self, cx: &App) -> Vec<usize> {
        self.front_document()
            .map(|document| {
                let state = document.editor.read(cx);
                let map = state.display_map();
                (0..state.text().lines_len())
                    .filter(|line| map.is_buffer_line_hidden(*line))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The cursor's byte offset in the file in front.
    pub fn cursor_offset(&self, cx: &App) -> Option<usize> {
        let document = self.documents.get(self.options.active_path.as_ref()?)?;
        Some(document.editor.read(cx).cursor())
    }

    /// The text of the file in front.
    pub fn front_text(&self, cx: &App) -> Option<String> {
        let document = self.documents.get(self.options.active_path.as_ref()?)?;
        Some(document.editor.read(cx).value().to_string())
    }

    /// The title of the question the workspace asks over the editor.
    pub fn question(&self) -> Option<&str> {
        self.dialogs.title()
    }

    /// Answer the question about an edited file that is about to close, as its buttons do.
    pub fn answer_unsaved_file(
        &mut self,
        choice: Option<UnsavedFileChoice>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialogs.answer_unsaved_file(choice, window, cx);
    }

    /// Whether any open file has unsaved changes.
    pub fn has_dirty(&self) -> bool {
        self.documents.values().any(|document| document.dirty)
    }

    /// Open (or bring forward) a file, as the tab's `openEditor` does.
    pub fn open(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.options.paths.contains(&path) {
            self.options.paths.push(path.clone());
        }
        self.options.active_path = Some(path.clone());
        self.options.terminal_shown = false;
        self.sync(window, cx);
        cx.emit(RemoteEditorEvent::Activate(path));
        cx.notify();
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Typing rewrites the document; only whether the active file has been
        // opened at all decides whether it still needs loading.
        if let Some(path) = self.options.active_path.clone()
            && !self.foreign.contains_key(&path)
        {
            if let Some(kind) = self.foreign_kind(&path, cx) {
                self.open_foreign(path, kind, None, window, cx);
            } else if !self.documents.contains_key(&path) {
                self.load(path, window, cx);
            }
        }
        self.handle
            .file_in_front
            .set(self.options.active_path.is_some() && !self.options.terminal_shown);
        self.unsaved_changed(cx);
        // The file takes the keyboard when it comes to the front (activated, revealed, done
        // loading), once: the shell syncs on every render, and taking it back each time
        // sent everything typed anywhere else in the window (the file browser's path, the
        // sidebar search) into the file.
        let showing = self.options.active && !self.options.terminal_shown;
        if !showing {
            self.focused_for = None;
        } else if let Some(path) = self.options.active_path.clone()
            && self.focused_for.as_deref() != Some(path.as_str())
            && !self.dialogs.is_open()
        {
            let focus = match self.foreign.get(&path) {
                // A view that takes no keys leaves them to the strip and its chords.
                Some(open) => Some(Some(
                    open.tab.focus.clone().unwrap_or_else(|| self.focus.clone()),
                )),
                None => self
                    .documents
                    .get(&path)
                    .filter(|document| !document.loading)
                    .map(|document| Some(document.editor.read(cx).focus_handle(cx))),
            };
            if let Some(focus) = focus {
                if let Some(focus) = focus
                    && !focus.is_focused(window)
                {
                    window.focus(&focus, cx);
                }
                self.focused_for = Some(path);
            }
        }
        self.apply_reveal(window, cx);
    }

    /// The kind of tab `path` is shown as instead of as text.
    fn foreign_kind(&self, path: &str, cx: &App) -> Option<Rc<dyn ForeignTabKind>> {
        if self.as_text.contains(path) {
            return None;
        }
        kind_for(path, &self.options.source, cx)
    }

    fn open_foreign(
        &mut self,
        path: String,
        kind: Rc<dyn ForeignTabKind>,
        refused: Option<ApiError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = ForeignTabRequest {
            tab_id: self.options.tab_id.clone(),
            path: path.clone(),
            source: self.options.source.clone(),
            refused,
            host: ForeignTabHost {
                workspace: self.this.clone(),
                path: path.clone(),
            },
        };
        let tab = kind.open(request, window, cx);
        self.foreign.insert(path, OpenForeign { kind, tab });
    }

    /// `setShownAsText`: a file that would be shown as itself, opened as text all the same,
    /// or shown as itself again.
    pub(super) fn set_shown_as_text(
        &mut self,
        path: &str,
        text: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = if text {
            self.as_text.insert(path.to_string())
        } else {
            self.as_text.remove(path)
        };
        if !changed {
            return;
        }
        if text {
            self.foreign.remove(path);
        }
        self.focused_for = None;
        self.sync(window, cx);
        cx.notify();
    }

    /// Open a tab that is not text anew.
    pub(super) fn reopen_foreign(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.foreign.remove(path).is_none() {
            return;
        }
        self.focused_for = None;
        if self.documents.contains_key(path) && self.foreign_kind(path, cx).is_none() {
            // It stood in for a file the editor turned down: the text is asked for again.
            self.load(path.to_string(), window, cx);
        }
        self.sync(window, cx);
        cx.notify();
    }

    /// `openEditor(tabId, path)` from one of the tabs: the tab around the editor opens it.
    pub(super) fn open_beside(&mut self, path: &str, cx: &mut Context<Self>) {
        cx.emit(RemoteEditorEvent::Open(path.to_string()));
    }

    /// Keep the file that is only being looked at (`onKeep`).
    pub fn keep(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.options.preview_path.as_deref() == Some(path) {
            self.options.preview_path = None;
            cx.emit(RemoteEditorEvent::Keep(path.to_string()));
            cx.notify();
        }
    }

    /// The edited files changed, or whether they can be written: the registry's answers and
    /// the desktop shell's note follow.
    fn unsaved_changed(&mut self, cx: &mut Context<Self>) {
        let unsaved: Vec<UnsavedFile> = self
            .dirty_paths()
            .iter()
            .map(|path| self.unsaved_file(path))
            .collect();
        note_unsaved_files(
            &self.options.tab_id,
            Some(self.window_key),
            !unsaved.is_empty(),
        );
        *self.handle.unsaved.borrow_mut() = unsaved;
        // A file with changes is no longer one that was only looked at.
        if let Some(preview) = self.options.preview_path.clone()
            && self.documents.get(&preview).is_some_and(|doc| doc.dirty)
        {
            self.keep(&preview, cx);
        }
    }

    /// An edited file as the questions about closing it name it, with the way to save it
    /// where it can be written now.
    fn unsaved_file(&self, path: &str) -> UnsavedFile {
        let writable = self.options.source.available()
            && self.documents.get(path).is_some_and(Document::savable);
        UnsavedFile {
            name: base_name(path),
            folder: folder_of(path),
            save: writable.then(|| self.saver(path)),
        }
    }

    /// Writes `path` for a question about closing it. The question stays open for a while;
    /// what is saved is the file as it is by then.
    fn saver(&self, path: &str) -> SaveFile {
        let (workspace, cx, path) = (self.this.clone(), self.async_cx.clone(), path.to_string());
        Rc::new(move || Box::pin(save_to_close(workspace.clone(), cx.clone(), path.clone())))
    }

    /// Jump once per link, after the file is loaded and in front (`setPosition`).
    fn apply_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, position)) = self.reveal.clone() else {
            return;
        };
        if self.options.terminal_shown
            || self.options.active_path.as_deref() != Some(path.as_str())
            || self.foreign.contains_key(&path)
        {
            return;
        }
        let Some(document) = self.documents.get(&path).filter(|doc| doc.savable()) else {
            return;
        };
        self.reveal = None;
        let editor = document.editor.clone();
        // `model.validatePosition`: a line of the file, a column of the line.
        let lines = editor.read(cx).text().lines_len().max(1);
        let line = (position.line_number.max(1) as usize).min(lines) - 1;
        let target = Position::new(line as u32, position.column.max(1) - 1);
        editor.update(cx, |state, cx| {
            state.set_cursor_position(target, window, cx)
        });
        self.center = Some((path, line, 0));
        self.apply_center(window, cx);
        cx.notify();
    }

    /// `revealPositionInCenter`, once the editor was drawn with the file: a file that arrived
    /// in this frame has no height to center in yet.
    fn apply_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, line, frames)) = self.center.clone() else {
            return;
        };
        let shown = !self.options.terminal_shown
            && self.options.active_path.as_deref() == Some(path.as_str());
        let Some(document) = self.documents.get(&path).filter(|_| shown) else {
            self.center = None;
            return;
        };
        let editor = document.editor.clone();
        let (line_height, viewport, scroll_x) = {
            let state = editor.read(cx);
            (
                state.line_height().unwrap_or(px(18.)),
                state.input_bounds().size.height,
                state.scroll_offset().x,
            )
        };
        if viewport <= px(0.) {
            self.center = (frames < REVEAL_FRAMES).then(|| {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
                (path, line, frames + 1)
            });
            return;
        }
        self.center = None;
        let top = px(EDITOR_PADDING_TOP) + line_height * line as f32;
        let y = ((viewport - line_height) / 2. - top).min(px(0.));
        editor.update(cx, |state, cx| {
            state.set_scroll_offset(muxus_ui::gpui_kit::point(scroll_x, y), cx)
        });
    }

    fn new_editor(
        &mut self,
        path: &str,
        content: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<EditorState>, Subscription, DocumentFeatures) {
        let language = self.language(path, content);
        let grammar = if content.len() > MAX_HIGHLIGHT_BYTES {
            "text"
        } else {
            highlighter_language(&language, path)
        };
        let readonly = !self.options.source.available();
        let value = content.to_string();
        let probe: SharedProbe = Rc::new(RefCell::new(HighlighterProbe::default()));
        let factory_probe = probe.clone();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language(grammar)
                .tab_size(TabSize {
                    tab_size: 2,
                    hard_tabs: false,
                })
                .soft_wrap(false)
                .default_value(value);
            state.set_highlighter_factory(remote_editor_highlighters(factory_probe), cx);
            state.set_readonly(readonly, cx);
            state
        });
        let watched = path.to_string();
        let events = cx.subscribe_in(&editor, window, move |this, editor, event, _, cx| {
            if let InputEvent::Blur = event {
                this.suggest_blurred(&watched, cx);
            }
            if let InputEvent::Change = event
                && let Some(document) = this.documents.get_mut(&watched)
            {
                let text = editor.read(cx).value();
                document.dirty = text.as_ref() != document.saved_content;
                document.conflict = false;
                this.unsaved_changed(cx);
                this.hover_dismiss(cx);
                this.text_changed(&watched, cx);
                this.sr_text_changed(&watched, cx);
                cx.notify();
            }
        });
        // What changed where: a snippet's stops and the suggestions go by it.
        let edited = path.to_string();
        let edits = cx.subscribe_in(
            &editor,
            window,
            move |this, _, event: &InputEditsEvent, window, cx| {
                this.suggest_edited(&edited, event, window, cx);
            },
        );
        let events = Subscription::join(events, edits);
        let observed = path.to_string();
        cx.observe_in(&editor, window, move |this, editor, window, cx| {
            let app = cx.theme().app;
            if let Some(document) = this.documents.get_mut(&observed) {
                document.features.cursor_moved(&editor, app, cx);
            }
            this.hover_editor_changed(&observed, cx);
            this.suggest_look(&observed, window, cx);
            cx.notify();
        })
        .detach();
        let features = DocumentFeatures::install(&editor, probe, cx);
        (editor, events, features)
    }

    /// Monaco's colors for the file's grammar. Restyling hands the editor a new token
    /// resolver, which recolors every line: done only when the theme or the grammar changes,
    /// not on every render (that, and detecting the language on the whole text each time,
    /// made typing lag and fast keystrokes go missing).
    fn style_editor(&mut self, path: &str, editor: &Entity<EditorState>, cx: &mut App) {
        let app = cx.theme().app;
        let grammar = {
            // Only the first line (a shebang) says anything the path does not.
            let first_line = {
                use muxus_ui::gpui_kit::base::input::RopeExt as _;
                editor.read(cx).text().slice_line(0).to_string()
            };
            let language = self.language(path, &first_line);
            highlighter_language(&language, path)
        };
        let Some(document) = self.documents.get_mut(path) else {
            return;
        };
        if document.styled == Some((app.id, grammar)) {
            return;
        }
        document.styled = Some((app.id, grammar));
        // The Nokia grammars name their tokens as Monarch does, like General Text.
        let tokens = if is_sr_language(grammar) {
            muxus_ui::syntax::MONARCH_GENERAL_TEXT
        } else {
            grammar
        };
        // Monaco's own colors in Light and Dark, the window theme's in the others
        // (`defineTheme` in `editor/monaco-setup.ts`).
        let base = muxus_ui::syntax::code_editor_style_for(app, tokens);
        let colors = MonacoColors::for_theme(app);
        let style = InputEditorStyle {
            fold_icon_renderer: Some(crate::util::code_editor::mouseover_fold_icons_in(
                colors.line_number,
            )),
            // Monaco's squiggles. A hint has none: its three dots are drawn over the text
            // (`overlays::hint_layer`).
            diagnostics: DiagnosticColors {
                error: colors.error,
                warning: colors.warning,
                info: super::palette::WidgetColors::for_theme(app).info,
                hint: alpha(colors.error, 0.),
            },
            ..base
        };
        let widgets = super::palette::WidgetColors::for_theme(app);
        editor.update(cx, |state, cx| {
            // A folded line as Monaco marks it (`foldingHighlight`): tinted across the
            // editor, with "⋯" after its text that unfolds it.
            state.set_fold_background(Some(widgets.fold_background), cx);
            let ink = widgets.fold_placeholder;
            state.set_fold_placeholder_renderer(
                Some(Rc::new(move |_| {
                    div()
                        .mx(px(2.6))
                        .font_family(fonts::MONO)
                        .text_size(px(13.))
                        .text_color(ink)
                        .child("\u{22ef}")
                        .into_any_element()
                })),
                cx,
            );
            state.set_editor_style(style);
            // Monaco: 12px above the first line, line numbers ending 54px in
            // and the text starting 25px after them; the engine keeps 24px
            // between them.
            // (GPUI sets the first line a pixel lower than Chrome does.)
            state.set_editor_paddings(Edges {
                top: px(EDITOR_PADDING_TOP),
                right: px(14.),
                bottom: px(EDITOR_PADDING_BOTTOM),
                left: px(EDITOR_PADDING_LEFT),
            });
        });
    }

    fn language(&self, path: &str, content: &str) -> String {
        self.language_overrides
            .get(path)
            .cloned()
            .unwrap_or_else(|| language_for_path(path, content).to_string())
    }

    /// `load`: read the file, or say why it cannot be.
    fn load(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.options.source.clone();
        if !self.documents.contains_key(&path) {
            let (editor, events, features) = self.new_editor(&path, "", window, cx);
            self.documents.insert(
                path.clone(),
                Document {
                    editor,
                    saved_content: String::new(),
                    mtime_ms: None,
                    loaded: false,
                    loading: true,
                    saving: false,
                    conflict: false,
                    error: None,
                    dirty: false,
                    tab_size: 2,
                    hard_tabs: false,
                    crlf: false,
                    wrap: false,
                    styled: None,
                    features,
                    minimap: SharedMinimap::default(),
                    minimap_room: Rc::new(Cell::new(0.)),
                    text_box: Rc::default(),
                    analysis: None,
                    sr: None,
                    outline: None,
                    sticky_model: RefCell::new(None),
                    snippet: None,
                    _events: events,
                },
            );
        }
        let document = self.documents.get_mut(&path).expect("just inserted");
        document.loading = true;
        document.conflict = false;
        document.error = None;
        if !source.available() {
            document.loading = false;
            document.error =
                Some("The SSH session is disconnected. Reconnect to load this file.".into());
            cx.notify();
            return;
        }
        let task_path = path.clone();
        // The read the file browser started when the button went down, where there is one.
        let read = read_editor_file(&source, &path, cx);
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.loads.remove(&task_path);
                let Some(document) = this.documents.get_mut(&task_path) else {
                    return;
                };
                document.loading = false;
                let mut refused = None;
                match result {
                    Ok(file) => {
                        document.saved_content = file.content.clone();
                        document.mtime_ms = file.mtime_ms;
                        document.dirty = false;
                        // What the file is indented with is guessed once, when it is first
                        // read (Monaco's `detectIndentation` of a new model).
                        let guessed = (!document.loaded)
                            .then(|| super::indentation::guess_indentation(&file.content, 2, true));
                        document.loaded = true;
                        document.crlf = file.content.contains("\r\n");
                        let editor = document.editor.clone();
                        let content = file.content;
                        if let Some((insert_spaces, tab_size)) = guessed {
                            document.tab_size = tab_size;
                            document.hard_tabs = !insert_spaces;
                        }
                        let tab = TabSize {
                            tab_size: document.tab_size,
                            hard_tabs: document.hard_tabs,
                        };
                        editor.update(cx, |state, cx| {
                            state.set_value(content.clone(), window, cx);
                            state.set_tab_size(tab, cx);
                        });
                        // The language follows the contents (a shebang) once they are here.
                        let language = this.language(&task_path, &content);
                        let grammar = if content.len() > MAX_HIGHLIGHT_BYTES {
                            "text"
                        } else {
                            highlighter_language(&language, &task_path)
                        };
                        editor.update(cx, |state, cx| state.set_highlighter(grammar, cx));
                        if let Some(document) = this.documents.get_mut(&task_path) {
                            document.dirty = false;
                        }
                        this.text_changed(&task_path, cx);
                    }
                    Err(error) => {
                        document.error = Some(error.message.clone());
                        refused = Some(error);
                    }
                }
                // What the editor turns down for what it is goes to whoever offers it to
                // other programs (`FileFallback`).
                if let Some(error) = refused
                    && let Some(kind) = kind_for_refused(&task_path, &error, cx)
                {
                    this.open_foreign(task_path.clone(), kind, Some(error), window, cx);
                }
                this.sync(window, cx);
                cx.notify();
            });
        });
        self.loads.insert(path, task);
        cx.notify();
    }

    fn dirty_paths(&self) -> Vec<String> {
        self.options
            .paths
            .iter()
            .filter(|path| self.documents.get(*path).is_some_and(|doc| doc.dirty))
            .cloned()
            .collect()
    }

    fn saving_count(&self) -> usize {
        self.documents.values().filter(|doc| doc.saving).count()
    }

    /// `save`: resolves whether the file was saved.
    fn save(
        &mut self,
        path: String,
        force: bool,
        announce: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<bool>> {
        let source = self.options.source.clone();
        let document = self.documents.get_mut(&path)?;
        if !source.available() || !document.savable() || document.saving {
            return None;
        }
        let content = document.editor.read(cx).value().to_string();
        document.saving = true;
        document.conflict = false;
        let request = EditorFileSaveRequest {
            content: with_line_endings(&content, document.crlf),
            expected_mtime_ms: document.mtime_ms,
            force: Some(force),
        };
        cx.notify();
        let backend = services(cx).backend;
        Some(cx.spawn(async move |this, cx| {
            let result = save_file(&backend, &source, &path, request).await;
            this.update(cx, |this, cx| {
                // Whoever waited for this save goes on once it is known how it ended.
                let waiting = std::mem::take(&mut this.save_waits);
                let saved = {
                    let Some(document) = this.documents.get_mut(&path) else {
                        return false;
                    };
                    document.saving = false;
                    match result {
                        Ok(response) => {
                            document.saved_content = content.clone();
                            document.mtime_ms = response.mtime_ms;
                            document.conflict = false;
                            document.error = None;
                            let current = document.editor.read(cx).value();
                            document.dirty = current.as_ref() != content;
                            if announce {
                                notify(Status::Success, format!("Saved {}", base_name(&path)), cx);
                            }
                            true
                        }
                        Err(error) if is_conflict(&error) => {
                            document.conflict = true;
                            false
                        }
                        Err(error) => {
                            notify_error(&error, cx);
                            false
                        }
                    }
                };
                this.unsaved_changed(cx);
                for wait in waiting {
                    let _ = wait.try_send(());
                }
                cx.notify();
                saved
            })
            .unwrap_or(false)
        }))
    }

    fn save_active(&mut self, force: bool, cx: &mut Context<Self>) {
        if let Some(path) = self.options.active_path.clone()
            && let Some(task) = self.save(path, force, true, cx)
        {
            task.detach();
        }
    }

    /// `saveAll`: one toast for however many files were saved.
    fn save_all(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .dirty_paths()
            .into_iter()
            .filter(|path| !self.documents.get(path).is_some_and(|doc| doc.saving))
            .collect();
        if paths.is_empty() {
            return;
        }
        let first = paths[0].clone();
        let tasks: Vec<Task<bool>> = paths
            .into_iter()
            .filter_map(|path| self.save(path, false, false, cx))
            .collect();
        cx.spawn(async move |_, cx| {
            let mut saved = 0;
            for task in tasks {
                if task.await {
                    saved += 1;
                }
            }
            if saved > 0 {
                cx.update(|cx| {
                    let message = if saved == 1 {
                        format!("Saved {}", base_name(&first))
                    } else {
                        format!("Saved {saved} files")
                    };
                    notify(Status::Success, message, cx)
                });
            }
        })
        .detach();
    }

    /// `close`: an edited file offers to save it first, and stays when that is turned down,
    /// does not work, or more was typed while it was written.
    pub fn close(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self.documents.get(&path).is_some_and(|doc| doc.dirty);
        if !dirty {
            self.drop_file(path, window, cx);
            return;
        }
        let file = self.unsaved_file(&path);
        let questions = OwnQuestions {
            workspace: self.this.clone(),
            cx: self.async_cx.clone(),
        };
        cx.spawn_in(window, async move |this, cx| {
            if confirm_unsaved_file(&file, &questions).await {
                let _ = this.update_in(cx, |this, window, cx| this.drop_file(path, window, cx));
            }
        })
        .detach();
    }

    fn drop_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(document) = self.documents.remove(&path) {
            Self::forget_sr(&document, cx);
        }
        self.language_overrides.remove(&path);
        self.loads.remove(&path);
        self.foreign.remove(&path);
        self.as_text.remove(&path);
        // As the tab store does: the neighbour takes its place.
        let mut tabs = EditorTabs {
            paths: std::mem::take(&mut self.options.paths),
            active: self.options.active_path.take(),
            preview: self.options.preview_path.take(),
        };
        let was_active = tabs.active.as_deref() == Some(path.as_str());
        tabs.close(&path);
        self.options.paths = tabs.paths;
        self.options.active_path = tabs.active;
        self.options.preview_path = tabs.preview;
        if was_active {
            self.reveal = None;
        }
        self.sync(window, cx);
        cx.emit(RemoteEditorEvent::Close(path));
        cx.notify();
    }

    fn activate(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        self.options.active_path = Some(path.clone());
        self.options.terminal_shown = false;
        self.reveal = None;
        self.sync(window, cx);
        cx.emit(RemoteEditorEvent::Activate(path));
        cx.notify();
    }

    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.options.terminal_shown = true;
        self.reveal = None;
        self.sync(window, cx);
        cx.emit(RemoteEditorEvent::ShowTerminal);
        cx.notify();
    }

    fn activate_relative(&mut self, offset: isize, window: &mut Window, cx: &mut Context<Self>) {
        let paths = &self.options.paths;
        let Some(active) = &self.options.active_path else {
            return;
        };
        if paths.len() < 2 {
            return;
        }
        let index = paths.iter().position(|p| p == active).unwrap_or(0) as isize;
        let next = (index + offset).rem_euclid(paths.len() as isize) as usize;
        let path = paths[next].clone();
        self.activate(path, window, cx);
    }

    /// The strip's arrow keys reach the terminal entry ahead of the files.
    fn strip_entries(&self) -> Vec<Option<String>> {
        let mut entries: Vec<Option<String>> = Vec::new();
        if self.options.terminal_entry {
            entries.push(None);
        }
        entries.extend(self.options.paths.iter().cloned().map(Some));
        entries
    }

    fn strip_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let entries = self.strip_entries();
        if entries.is_empty() {
            return false;
        }
        let selected = if self.options.terminal_shown {
            None
        } else {
            self.options.active_path.clone()
        };
        let index = entries.iter().position(|e| *e == selected).unwrap_or(0);
        let target = match key {
            "left" | "right" => {
                if entries.len() < 2 {
                    return true;
                }
                let offset: isize = if key == "left" { -1 } else { 1 };
                let next = (index as isize + offset).rem_euclid(entries.len() as isize) as usize;
                entries[next].clone()
            }
            "home" => entries[0].clone(),
            "end" => entries[entries.len() - 1].clone(),
            _ => return false,
        };
        match target {
            None => self.show_terminal(window, cx),
            Some(path) => self.activate(path, window, cx),
        }
        true
    }

    /// The editor's commands (`editor.addCommand`): Ctrl/Cmd+S, Ctrl/Cmd+K S,
    /// Ctrl/Cmd+W, Ctrl/Cmd+PageDown/PageUp, Alt+Z.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.terminal_shown || self.options.active_path.is_none() {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let primary = modifiers.platform || modifiers.control;
        let key = keystroke.key.as_str();
        // A key takes the hover away.
        self.hover_dismiss(cx);
        if modifiers.control
            && !modifiers.shift
            && !modifiers.alt
            && key == "space"
            && self.suggest_by_hand(window, cx)
        {
            cx.stop_propagation();
            return;
        }
        if self
            .options
            .active_path
            .as_ref()
            .is_some_and(|path| self.foreign.contains_key(path))
        {
            // A tab that is not text has the strip's chords only.
            match (primary, modifiers.shift, modifiers.alt, key) {
                (true, false, false, "w") => {
                    cx.stop_propagation();
                    if let Some(path) = self.options.active_path.clone() {
                        self.close(path, window, cx);
                    }
                }
                (true, false, false, "pagedown") => {
                    cx.stop_propagation();
                    self.activate_relative(1, window, cx);
                }
                (true, false, false, "pageup") => {
                    cx.stop_propagation();
                    self.activate_relative(-1, window, cx);
                }
                _ => {}
            }
            return;
        }
        if let Some(started) = self.chord_started.take()
            && started.elapsed() < Duration::from_secs(5)
            && key == "s"
            && !modifiers.alt
        {
            cx.stop_propagation();
            self.save_all(cx);
            return;
        }
        match (primary, modifiers.shift, modifiers.alt, key) {
            (true, false, false, "s") => {
                cx.stop_propagation();
                self.save_active(false, cx);
            }
            (true, false, false, "k") => {
                cx.stop_propagation();
                self.chord_started = Some(Instant::now());
            }
            (true, false, false, "w") => {
                cx.stop_propagation();
                if let Some(path) = self.options.active_path.clone() {
                    self.close(path, window, cx);
                }
            }
            (true, false, false, "pagedown") => {
                cx.stop_propagation();
                self.activate_relative(1, window, cx);
            }
            (true, false, false, "pageup") => {
                cx.stop_propagation();
                self.activate_relative(-1, window, cx);
            }
            (false, false, true, "z") => {
                cx.stop_propagation();
                self.toggle_wrap(window, cx);
            }
            (true, false, false, "g") => {
                cx.stop_propagation();
                self.open_goto_line(window, cx);
            }
            // `editor.action.quickOutline`.
            (true, true, false, "o") => {
                if self.open_goto_symbol_in_front(window, cx) {
                    cx.stop_propagation();
                }
            }
            (false, false, false, "escape") if self.goto_symbol.is_some() => {
                cx.stop_propagation();
                self.close_goto_symbol(true, window, cx);
            }
            (false, true, true, "f") => {
                cx.stop_propagation();
                self.format_document(window, cx);
            }
            // F8 / Shift+F8 (`marker.nextInFiles`/`prevInFiles`) and Alt+F8 / Shift+Alt+F8
            // (`marker.next`/`prev`): one file, so the same walk.
            (false, shift, _, "f8") => {
                cx.stop_propagation();
                self.step_marker(!shift, window, cx);
            }
            (false, false, false, "escape") if self.goto.is_some() => {
                cx.stop_propagation();
                self.close_goto_line(false, window, cx);
            }
            (false, _, false, "escape") if self.problem_widget_open() => {
                cx.stop_propagation();
                self.close_problem_widget(window, cx);
            }
            _ => {}
        }
    }

    fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(document) = self.active_document_mut() {
            document.wrap = !document.wrap;
            let wrap = document.wrap;
            document
                .editor
                .clone()
                .update(cx, |state, cx| state.set_soft_wrap(wrap, window, cx));
            cx.notify();
        }
    }

    fn active_document_mut(&mut self) -> Option<&mut Document> {
        let path = self.options.active_path.clone()?;
        self.documents.get_mut(&path)
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let local = self.options.source.local();
        if !self.documents.get(&path).is_some_and(|doc| doc.dirty) {
            self.load(path, window, cx);
            return;
        }
        let answer = self.dialogs.confirm(
            ConfirmOptions {
                title: if local {
                    "Reload from disk?".into()
                } else {
                    "Reload from remote?".into()
                },
                description: Some("Your unsaved changes to this file are discarded.".into()),
                confirm_label: "Discard and reload".into(),
                destructive: true,
                ..ConfirmOptions::default()
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.confirmed {
                let _ = this.update_in(cx, |this, window, cx| this.load(path, window, cx));
            }
        })
        .detach();
    }

    fn reload_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let local = self.options.source.local();
        let answer = self.dialogs.confirm(
            ConfirmOptions {
                title: if local {
                    "Load the version on disk?".into()
                } else {
                    "Load the remote version?".into()
                },
                description: Some("Your unsaved changes to this file are discarded.".into()),
                confirm_label: "Discard and reload".into(),
                destructive: true,
                ..ConfirmOptions::default()
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.confirmed {
                let _ = this.update_in(cx, |this, window, cx| this.load(path, window, cx));
            }
        })
        .detach();
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        let (Some(path), EditorSource::Sftp(Some(conn))) = (
            self.options.active_path.clone(),
            self.options.source.clone(),
        ) else {
            return;
        };
        let backend = services(cx).backend;
        cx.spawn(async move |_, cx| {
            let result = async {
                let stream = backend.sftp_download(&conn, &path).await?;
                stream.read_all().await
            }
            .await;
            cx.update(|cx| match result {
                Ok(bytes) => super::super::panel::save_bytes(base_name(&path), bytes, cx),
                Err(error) => notify_error(&error, cx),
            });
        })
        .detach();
    }

    fn set_language(&mut self, language: &str, cx: &mut Context<Self>) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        self.language_overrides
            .insert(path.clone(), language.to_string());
        if let Some(document) = self.documents.get(&path) {
            let grammar = highlighter_language(language, &path);
            document
                .editor
                .update(cx, |state, cx| state.set_highlighter(grammar, cx));
        }
        self.text_changed(&path, cx);
        cx.notify();
    }

    fn set_indentation(&mut self, choice: Option<usize>, cx: &mut Context<Self>) {
        if let Some(document) = self.active_document_mut() {
            match choice {
                None => document.hard_tabs = true,
                Some(size) => {
                    document.hard_tabs = false;
                    document.tab_size = size;
                }
            }
            let tab = TabSize {
                tab_size: document.tab_size,
                hard_tabs: document.hard_tabs,
            };
            document
                .editor
                .clone()
                .update(cx, |state, cx| state.set_tab_size(tab, cx));
            cx.notify();
        }
    }

    fn set_line_ending(&mut self, crlf: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(document) = self.active_document_mut() {
            if document.crlf == crlf {
                return;
            }
            document.crlf = crlf;
            let editor = document.editor.clone();
            let text = editor.read(cx).value().to_string();
            let normalized = text.replace("\r\n", "\n");
            let next = if crlf {
                normalized.replace('\n', "\r\n")
            } else {
                normalized
            };
            editor.update(cx, |state, cx| state.set_value(next, window, cx));
            cx.notify();
        }
    }

    // --- language features --------------------------------------------------------------------

    /// The text of `path` changed: links, problems and highlights follow, at once for the
    /// usual file and after typing pauses for a large one.
    fn text_changed(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(document) = self.documents.get(path) else {
            return;
        };
        if document.editor.read(cx).text().len() <= ANALYSIS_IMMEDIATE_BYTES {
            self.analyze(path, cx);
            return;
        }
        let watched = path.to_string();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ANALYSIS_DELAY).await;
            let _ = this.update(cx, |this, cx| this.analyze(&watched, cx));
        });
        if let Some(document) = self.documents.get_mut(path) {
            document.analysis = Some(task);
        }
    }

    fn analyze(&mut self, path: &str, cx: &mut Context<Self>) {
        let app = cx.theme().app;
        let Some(document) = self.documents.get(path) else {
            return;
        };
        let first_line = document.editor.read(cx).text().slice_line(0).to_string();
        let language = self.language(path, &first_line);
        self.sync_sr(path, &language, cx);
        if let Some(document) = self.documents.get_mut(path) {
            document.analysis = None;
            let editor = document.editor.clone();
            document.features.text_changed(&editor, &language, app, cx);
        }
    }

    /// Format Document (Shift+Alt+F, the status bar's `{ }`): the languages Monaco formats
    /// here (JSON, CSS, SCSS, Less); the others are left as they are, as Monaco leaves them.
    fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.options.source.available() {
            return;
        }
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let Some(document) = self.documents.get(&path) else {
            return;
        };
        if document.loading {
            return;
        }
        if self.sr_format(window, cx) {
            return;
        }
        let Some(document) = self.documents.get(&path) else {
            return;
        };
        let text = document.editor.read(cx).value().to_string();
        let first_line = text.lines().next().unwrap_or("");
        let language = self.language(&path, first_line);
        let Some(formatted) =
            format_document(&language, &text, document.tab_size, !document.hard_tabs)
        else {
            return;
        };
        if formatted == text {
            return;
        }
        let editor = document.editor.clone();
        let position = editor.read(cx).cursor_position();
        editor.update(cx, |state, cx| {
            // One edit, undone in one step.
            state.select_all(window, cx);
            state.replace(formatted, window, cx);
            state.set_cursor_position(position, window, cx);
        });
    }

    /// F8 / Shift+F8 (and the status bar's problem count, `editor.action.marker.next`): the
    /// next or previous problem opens in Monaco's marker widget, with the cursor on it and
    /// the view centered on it when it was out of sight.
    fn step_marker(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.step_marker_from(forward, None, window, cx);
    }

    /// The step of F8 from `from`, or from the cursor.
    fn step_marker_from(
        &mut self,
        forward: bool,
        from: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let Some(document) = self.documents.get_mut(&path) else {
            return;
        };
        if document.loading || document.error.is_some() {
            return;
        }
        let editor = document.editor.clone();
        let (offset, text) = {
            let state = editor.read(cx);
            (from.unwrap_or(state.cursor()), state.text().to_string())
        };
        if document
            .features
            .step_marker(forward, offset, &text)
            .is_none()
        {
            return;
        }
        let Some(position) = document.features.widget().map(|widget| widget.position) else {
            return;
        };
        let (cursor, line, line_height, viewport, scroll) = {
            let state = editor.read(cx);
            (
                state.text().offset_to_position(position),
                state.text().offset_to_point(position).row,
                state.line_height().unwrap_or(px(18.)),
                state.input_bounds().size.height,
                state.scroll_offset(),
            )
        };
        let top = px(EDITOR_PADDING_TOP) + line_height * line as f32;
        let visible = top + scroll.y >= px(0.) && top + scroll.y + line_height <= viewport;
        editor.update(cx, |state, cx| {
            state.set_cursor_position(cursor, window, cx);
            if !visible && viewport > px(0.) {
                // `revealPositionInCenterIfOutsideViewport`.
                let y = ((viewport - line_height) / 2. - top).min(px(0.));
                state.set_scroll_offset(muxus_ui::gpui_kit::point(scroll.x, y), cx);
            }
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn problem_widget_open(&self) -> bool {
        self.options
            .active_path
            .as_ref()
            .and_then(|path| self.documents.get(path))
            .is_some_and(|document| document.features.widget().is_some())
    }

    /// Escape, the widget's close button: the widget goes, the editor keeps the keyboard.
    fn close_problem_widget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(document) = self.active_document_mut()
            && document.features.close_widget()
        {
            let editor = document.editor.clone();
            editor.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    /// The marker widget of the file in front, placed under its problem's line.
    fn render_problem_widget(
        &self,
        frame: EditorFrame,
        app: &'static muxus_ui::theme::AppTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let path = self.options.active_path.as_ref()?;
        let document = self.documents.get(path)?;
        let widget = document.features.widget()?;
        let state = document.editor.read(cx);
        let line_height = state.line_height().unwrap_or(px(18.));
        let point = state.text().offset_to_point(widget.position);
        let scroll = state.scroll_offset();
        let line_count = state.text().lines_len().max(1);
        // The arrow points at the problem's column (the second when it is the first, as
        // Monaco moves it there), tabs expanded.
        let line_text = state.text().slice_line(point.row).to_string();
        let mut column = 0usize;
        for c in line_text[..point.column.min(line_text.len())].chars() {
            column += if c == '\t' {
                document.tab_size - column % document.tab_size.max(1)
            } else {
                1
            };
        }
        let column = column.max(1);
        let left = content_left(&frame, line_count, window);
        let digit = char_width(&frame, window);
        let place = WidgetPlace {
            top: px(EDITOR_PADDING_TOP) + line_height * (point.row + 1) as f32 + scroll.y,
            arrow_x: Pixels::from(left + column as f32 * digit) + scroll.x,
            right: Pixels::from(document.minimap_room.get() + RULER_WIDTH),
            line_height: 18.,
        };
        let actions = WidgetActions {
            next: Box::new(cx.listener(|this, _, window, cx| this.step_marker(true, window, cx))),
            previous: Box::new(
                cx.listener(|this, _, window, cx| this.step_marker(false, window, cx)),
            ),
            close: Box::new(
                cx.listener(|this, _, window, cx| this.close_problem_widget(window, cx)),
            ),
        };
        Some(render_problem_widget(
            widget,
            base_name(path).to_string().into(),
            place,
            app,
            actions,
        ))
    }

    /// Go to Line (Ctrl/Cmd+G, the status bar's position).
    fn open_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_line_show(":".to_string(), window, cx);
    }

    /// Go to Symbol for the file in front, when it has an outline to go by.
    fn open_goto_symbol_in_front(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.goto_symbol_show("@".to_string(), false, window, cx)
    }

    /// Open Go to Line with `value` in its field.
    fn goto_line_show(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(goto) = &self.goto {
            let focus = goto.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            return;
        }
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let Some(document) = self.documents.get(&path) else {
            return;
        };
        if document.loading || document.error.is_some() || self.options.terminal_shown {
            return;
        }
        // The quick input is one: what else it was open for ends here.
        self.goto_symbol = None;
        let scroll_before = document.editor.read(cx).scroll_offset();
        let caret = value.len();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).default_value(value);
            // Typing goes after the prefix.
            state.set_selected_range(caret..caret, cx);
            state
        });
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.goto_line_typed(window, cx),
                    InputEvent::PressEnter { .. } => this.close_goto_line(true, window, cx),
                    InputEvent::Blur => this.close_goto_line(false, window, cx),
                    InputEvent::Focus => {}
                },
            );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.goto = Some(GotoLine {
            path,
            input,
            target: GotoTarget {
                line: None,
                column: 1,
                label: String::new(),
            },
            scroll_before,
            _events: events,
        });
        self.preview_goto_line(cx);
        cx.notify();
    }

    /// What is typed changed: another line to show, or with an "@" in front, where the file
    /// has an outline, Go to Symbol (Monaco's quick input goes by its prefix).
    fn goto_line_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(goto) = self.goto.as_ref() else {
            return;
        };
        let value = goto.input.read(cx).value().to_string();
        if value.starts_with('@') && self.goto_symbol_show(value, true, window, cx) {
            return;
        }
        self.preview_goto_line(cx);
    }

    /// Show where the typed position leads: the line highlighted in the middle of the view.
    fn preview_goto_line(&mut self, cx: &mut Context<Self>) {
        let Some(goto) = self.goto.as_mut() else {
            return;
        };
        let Some(document) = self.documents.get(&goto.path) else {
            return;
        };
        let value = goto.input.read(cx).value().to_string();
        let typed = muxus_core::js::js_trim(&value);
        let typed = typed.strip_prefix(':').unwrap_or(typed);
        let editor = document.editor.clone();
        let state = editor.read(cx);
        let text = state.text().to_string();
        let lines: Vec<&str> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        let target = parse_position(typed, &lines, document.tab_size);
        let line_height = state.line_height().unwrap_or(px(18.));
        let viewport = state.input_bounds().size.height;
        let scroll_x = state.scroll_offset().x;
        if let Some(line) = target.line {
            // Revealed in the middle of the view (the line's band is the overlay's).
            let top = px(EDITOR_PADDING_TOP) + line_height * (line - 1) as f32;
            let y = ((viewport - line_height) / 2. - top).min(px(0.));
            editor.update(cx, |state, cx| {
                state.set_scroll_offset(muxus_ui::gpui_kit::point(scroll_x, y), cx)
            });
        }
        goto.target = target;
        cx.notify();
    }

    /// Enter goes to the position (nothing happens until one is typed); Escape and leaving
    /// the field put the view back where it was.
    fn close_goto_line(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if accept
            && self
                .goto
                .as_ref()
                .is_some_and(|goto| goto.target.line.is_none())
        {
            return;
        }
        let Some(goto) = self.goto.take() else {
            return;
        };
        if let Some(document) = self.documents.get(&goto.path) {
            let editor = document.editor.clone();
            match goto.target.line.filter(|_| accept) {
                Some(line) => editor.update(cx, |state, cx| {
                    let position =
                        Position::new((line - 1) as u32, (goto.target.column - 1) as u32);
                    state.set_cursor_position(position, window, cx);
                }),
                None => editor.update(cx, |state, cx| {
                    state.set_scroll_offset(goto.scroll_before, cx);
                    state.focus(window, cx);
                }),
            }
        }
        cx.notify();
    }

    fn render_goto_line(&self, theme: &Theme) -> Option<AnyElement> {
        let goto = self.goto.as_ref()?;
        let colors = MonacoColors::for_theme(theme.app);
        Some(goto_line_box(
            &colors,
            &goto.input,
            goto.target.label.clone(),
        ))
    }

    // --- rendering --------------------------------------------------------------------------

    fn strip_tab(
        &self,
        id: ElementId,
        active: bool,
        theme: &Theme,
    ) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
        let p = theme.palette;
        let mut tab = div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .min_w(px(120.))
            .max_w(px(220.))
            .h_full()
            .px(px(10.))
            .cursor_pointer()
            .border_r_1()
            .border_color(p.divider);
        if active {
            tab = tab.bg(p.background_default).child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(2.))
                    .bg(p.primary.main),
            );
        }
        tab
    }

    /// What a strip entry is called and shows (`entryName`): a file's name, or what the kind
    /// of tab it is says.
    fn strip_label(&self, path: &str, cx: &App) -> ForeignTabLabel {
        let kind = match self.foreign.get(path) {
            Some(open) => Some(open.kind.clone()),
            None => self.foreign_kind(path, cx),
        };
        kind.and_then(|kind| kind.label(path)).unwrap_or_else(|| {
            let name = base_name(path);
            ForeignTabLabel {
                icon_name: name.clone(),
                name,
                tooltip: None,
            }
        })
    }

    fn render_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme.palette;
        let selected = if self.options.terminal_shown {
            None
        } else {
            self.options.active_path.clone()
        };
        let mut strip = div()
            .id("editor-strip")
            .flex()
            .flex_none()
            .h(px(36.))
            .bg(p.sidebar)
            .border_b_1()
            .border_color(p.divider)
            .overflow_x_scroll();
        if self.options.terminal_entry {
            let pane_label = self.options.pane_label.clone();
            let name = pane_label.clone().unwrap_or_else(|| "Terminal".into());
            // `withChord`.
            let title = match &self.options.terminal_chord {
                Some(chord) => format!("{name} · {chord}"),
                None => name.clone(),
            };
            strip = strip.child(
                self.strip_tab("editor-terminal".into(), self.options.terminal_shown, theme)
                    .tooltip(Tooltip::text(title))
                    .on_click(cx.listener(|this, _, window, cx| this.show_terminal(window, cx)))
                    .child(icon(
                        if pane_label.is_some() {
                            "FolderOpenOutlined"
                        } else {
                            "Terminal"
                        },
                        18.,
                        p.text.secondary,
                    ))
                    .child(
                        label(name)
                            .size(12.5)
                            .line_height(12.5 * 1.43)
                            .color(p.text.primary)
                            .grow(),
                    ),
            );
        }
        for (index, path) in self.options.paths.iter().enumerate() {
            let active = selected.as_deref() == Some(path.as_str());
            let dirty = self.documents.get(path).is_some_and(|doc| doc.dirty);
            let entry = self.strip_label(path, cx);
            let looked_at = self.options.preview_path.as_deref() == Some(path.as_str());
            let group: SharedString = format!("editor-tab-{index}").into();
            let activate_path = path.clone();
            let close_path = path.clone();
            let middle_path = path.clone();
            let close_glyph = {
                let glyph = div().child(icon("Close", 14., p.action.active));
                if dirty {
                    glyph
                        .invisible()
                        .group_hover(group.clone(), |s| s.visible())
                } else {
                    glyph
                }
            };
            let mut close = div()
                .id(ElementId::NamedInteger("editor-close".into(), index as u64))
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(18.))
                .rounded(px(9.))
                .hover(|s| s.bg(p.action.hover))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close(close_path.clone(), window, cx);
                }))
                .child(close_glyph);
            if dirty {
                // The dot marks unsaved work at rest and steps aside for the ×
                // on hover, so closing is never a control you cannot see.
                close = close.child(
                    div()
                        .absolute()
                        .top(px(5.))
                        .left(px(5.))
                        .size(px(8.))
                        .rounded(px(4.))
                        .bg(p.text.secondary)
                        .group_hover(group.clone(), |s| s.invisible()),
                );
            }
            strip = strip.child(
                self.strip_tab(
                    ElementId::NamedInteger("editor-tab".into(), index as u64),
                    active,
                    theme,
                )
                .group(group)
                .tooltip(Tooltip::text(
                    entry.tooltip.clone().unwrap_or_else(|| path.clone()),
                ))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.activate(activate_path.clone(), window, cx);
                    // `onDoubleClick`.
                    if event.click_count() == 2 {
                        this.keep(&activate_path, cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| {
                        this.close(middle_path.clone(), window, cx)
                    }),
                )
                .child(file_type_icon(
                    &entry.icon_name,
                    muxus_core::api::SftpEntryType::File,
                ))
                .child({
                    let name = label(entry.name)
                        .size(12.5)
                        .line_height(12.5 * 1.43)
                        .color(p.text.primary)
                        .grow();
                    // Slanted while it is only being looked at, as editors mark such a tab.
                    if looked_at { name.italic() } else { name }
                })
                .child(close),
            );
        }
        strip
    }

    fn render_header(&self, path: &str, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let p = theme.palette;
        let caption = theme.typography.caption;
        let local = self.options.source.local();
        let available = self.options.source.available();
        let document = self.documents.get(path);
        let loading = document.is_none_or(|doc| doc.loading);
        let savable = document.is_some_and(Document::savable);
        let saving = document.is_some_and(|doc| doc.saving);
        let dirty = document.is_some_and(|doc| doc.dirty);
        let any_dirty = self.has_dirty();
        let saving_count = self.saving_count();
        let language = document
            .map(|doc| self.language(path, &doc.editor.read(cx).value()))
            .unwrap_or_else(|| GENERAL_TEXT_LANGUAGE_ID.into());
        let name = base_name(path);
        let mut header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_h(px(38.))
            .px(px(10.))
            .border_b_1()
            .border_color(p.divider)
            .child(file_type_icon(&name, muxus_core::api::SftpEntryType::File))
            .child(
                div()
                    .id("editor-path")
                    .flex_1()
                    .min_w_0()
                    .tooltip(Tooltip::text(path.to_string()))
                    .child(
                        label(path.to_string())
                            .family(fonts::MONO)
                            .size(caption.size)
                            .line_height(caption.line_height)
                            .color(p.text.secondary),
                    ),
            )
            .child(
                div().mr(px(4.)).child(
                    label(header_language_label(&language))
                        .size(caption.size)
                        .line_height(caption.line_height)
                        .color(p.text.disabled)
                        .no_truncate(),
                ),
            )
            .child(
                IconButton::new("editor-reload", "Refresh")
                    .tooltip(if local {
                        "Reload from disk"
                    } else {
                        "Reload from remote"
                    })
                    .disabled(loading && document.is_some_and(|doc| doc.loading))
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            );
        if self.as_text.contains(path)
            && kind_for(path, &self.options.source, cx).is_some_and(|kind| kind.also_text(path))
        {
            let shown = path.to_string();
            header = header.child(
                IconButton::new("editor-show-preview", "VisibilityOutlined")
                    .tooltip("Show preview")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_shown_as_text(&shown, false, window, cx)
                    })),
            );
        }
        if !local {
            header = header.child(
                IconButton::new("editor-download", "DownloadOutlined")
                    .tooltip("Download")
                    .disabled(!available)
                    .on_click(cx.listener(|this, _, _, cx| this.download(cx))),
            );
        }
        let save: AnyElement = if saving {
            div()
                .size(px(28.57))
                .flex()
                .items_center()
                .justify_center()
                .child(CircularProgress::new("editor-saving", 16., p.primary.main))
                .into_any_element()
        } else {
            IconButton::new("editor-save", "SaveOutlined")
                .tooltip("Save (Ctrl/Cmd+S)")
                .color(if dirty {
                    ButtonColor::Primary
                } else {
                    ButtonColor::Default
                })
                .disabled(!savable || !available)
                .on_click(cx.listener(|this, _, _, cx| this.save_active(false, cx)))
                .into_any_element()
        };
        let save_all: AnyElement = if saving_count > 0 {
            div()
                .size(px(28.57))
                .flex()
                .items_center()
                .justify_center()
                .child(CircularProgress::new(
                    "editor-saving-all",
                    16.,
                    p.primary.main,
                ))
                .into_any_element()
        } else {
            IconButton::new("editor-save-all", "SaveAsOutlined")
                .tooltip("Save all (Ctrl/Cmd+K, S)")
                .color(if any_dirty {
                    ButtonColor::Primary
                } else {
                    ButtonColor::Default
                })
                .disabled(!any_dirty || !available)
                .on_click(cx.listener(|this, _, _, cx| this.save_all(cx)))
                .into_any_element()
        };
        let close_path = path.to_string();
        header.child(save).child(save_all).child(
            IconButton::new("editor-close-file", "Close").on_click(
                cx.listener(move |this, _, window, cx| this.close(close_path.clone(), window, cx)),
            ),
        )
    }

    fn render_conflict(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let local = self.options.source.local();
        let p = theme.palette;
        let warning = p.warning;
        let body2 = theme.typography.body2;
        let dark = theme.mode.is_dark();
        // MUI's standard warning alert, square, with the two choices.
        let (bg, fg) = if dark {
            (
                muxus_ui::color::darken(warning.main, 0.9),
                muxus_ui::color::lighten(warning.main, 0.6),
            )
        } else {
            (
                muxus_ui::color::lighten(warning.main, 0.9),
                muxus_ui::color::darken(warning.main, 0.6),
            )
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .px(px(16.))
            .py(px(2.))
            .bg(bg)
            .text_color(fg)
            .child(div().flex().py(px(7.)).mr(px(12.)).child(icon(
                "ReportProblemOutlined",
                22.,
                warning.main,
            )))
            .child(
                div().flex_1().py(px(8.)).child(
                    paragraph(if local {
                        "The file changed on disk after you opened it."
                    } else {
                        "The remote file changed after you opened it."
                    })
                    .size(body2.size)
                    .line_height(body2.line_height)
                    .color(fg),
                ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.))
                    .child(
                        Button::new(
                            "editor-conflict-reload",
                            if local {
                                "Reload disk"
                            } else {
                                "Reload remote"
                            },
                        )
                        .color(ButtonColor::Inherit)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.reload_conflict(window, cx)),
                        ),
                    )
                    .child(
                        Button::new(
                            "editor-conflict-overwrite",
                            if local {
                                "Overwrite disk"
                            } else {
                                "Overwrite remote"
                            },
                        )
                        .contained()
                        .color(ButtonColor::Warning)
                        .on_click(cx.listener(|this, _, _, cx| this.save_active(true, cx))),
                    ),
            )
    }

    fn status_text(&self, cx: &App) -> Option<StatusLine> {
        let path = self.options.active_path.as_ref()?;
        let document = self.documents.get(path)?;
        let state = document.editor.read(cx);
        let Position { line, character } = state.cursor_position();
        let selected = state.selected_text().len_chars();
        let language = self.language(path, &state.value());
        Some(StatusLine {
            line: line as usize + 1,
            column: character as usize + 1,
            selected,
            problems: document.features.problem_counts(),
            tab_size: document.tab_size,
            hard_tabs: document.hard_tabs,
            crlf: document.crlf,
            wrap: document.wrap,
            language,
        })
    }

    fn render_status(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let widths = *self.select_widths.get_or_insert_with(|| {
            let measure = |options: &mut dyn Iterator<Item = &str>, window: &mut Window| {
                options
                    .map(|text| muxus_ui::text::measure_text(window, text, fonts::UI, 11., 400.))
                    .fold(0., f32::max)
            };
            SelectWidths {
                indent: measure(
                    &mut ["Tabs", "Spaces: 2", "Spaces: 4", "Spaces: 8"].into_iter(),
                    window,
                ),
                eol: measure(&mut ["LF", "CRLF"].into_iter(), window),
                language: measure(
                    &mut language_options().iter().map(|(_, name)| *name),
                    window,
                ),
            }
        });
        // The bar is the window's: the sidebar's ground, the divider, the secondary ink.
        let p = theme.palette;
        let (bg, fg) = (p.sidebar, p.text.secondary);
        let (border, hover) = (p.divider, p.action.hover);
        let readonly = !self.options.source.available();
        let status = self.status_text(cx);
        let text = |value: String| {
            label(value)
                .size(11.)
                .line_height(22.)
                .color(fg)
                .no_truncate()
        };
        let item = |id: &'static str, content: String| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.))
                .px(px(6.))
                .rounded(px(3.))
                .child(text(content))
        };
        // A native select is as wide as its widest option, its own paddings (5px and 17px),
        // the 4px the engine keeps before the text and the 16px of its arrow.
        let select = |id: &'static str, content: String, widest: f32, max: f32| {
            div()
                .id(id)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.))
                .w(px((widest + 42.).min(max)))
                .pl(px(9.))
                .pr(px(17.))
                .rounded(px(3.))
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(text(content))
                .child(div().absolute().right(px(2.)).top(px(4.)).child(icon(
                    "KeyboardArrowDown",
                    14.,
                    fg,
                )))
        };
        let mut bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(px(24.))
            .overflow_hidden()
            .border_t_1()
            .border_color(border)
            .bg(bg)
            .font_family(fonts::UI);
        let Some(status) = status else {
            return bar;
        };
        bar = bar.child(
            item(
                "editor-status-position",
                format!("Ln {}, Col {}", status.line, status.column),
            )
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(Tooltip::text("Go to line (Ctrl/Cmd+G)"))
            .on_click(cx.listener(|this, _, window, cx| this.open_goto_line(window, cx))),
        );
        if status.selected > 0 {
            bar = bar.child(item(
                "editor-status-selection",
                format!("{} selected", status.selected),
            ));
        }
        let (errors, warnings) = status.problems;
        if errors + warnings > 0 {
            bar = bar.child(
                item("editor-status-problems", format!("ⓧ {errors} △ {warnings}"))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(Tooltip::text("Go to next problem (F8)"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.step_marker(true, window, cx)),
                    ),
            );
        }
        bar = bar.child(div().flex_1().min_w(px(8.)));
        if let Some(sr) = self.render_sr_status(theme, cx) {
            bar = bar.child(sr);
        }
        let wrap = div()
            .id("editor-status-wrap")
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .px(px(6.))
            .rounded(px(3.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when_wrap(status.wrap, hover)
            .tooltip(Tooltip::text("Toggle word wrap (Alt+Z)"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_wrap(window, cx)))
            .child(text("Wrap".into()));
        let format = div()
            .id("editor-status-format")
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.))
            .px(px(6.))
            .rounded(px(3.))
            .when_disabled(readonly)
            .when_hoverable(!readonly, hover)
            .tooltip(Tooltip::text("Format document (Shift+Alt+F)"))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !readonly {
                    this.format_document(window, cx);
                }
            }))
            .child(text("{ }".into()));
        let indentation = if status.hard_tabs {
            "Tabs".to_string()
        } else {
            format!("Spaces: {}", status.tab_size)
        };
        bar.child(wrap)
            .child(format)
            .child(
                select("editor-status-indent", indentation, widths.indent, 112.)
                    .tooltip(Tooltip::text("Select indentation"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &muxus_ui::gpui_kit::MouseDownEvent, _, cx| {
                            this.status_menu = Some((StatusMenu::Indentation, event.position));
                            cx.notify();
                        }),
                    ),
            )
            .child(
                select(
                    "editor-status-eol",
                    if status.crlf { "CRLF" } else { "LF" }.into(),
                    widths.eol,
                    112.,
                )
                .tooltip(Tooltip::text("Select end of line sequence"))
                .when_disabled(readonly)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(
                        move |this, event: &muxus_ui::gpui_kit::MouseDownEvent, _, cx| {
                            if !readonly {
                                this.status_menu = Some((StatusMenu::LineEnding, event.position));
                                cx.notify();
                            }
                        },
                    ),
                ),
            )
            .child(
                item("editor-status-encoding", "UTF-8".into())
                    .tooltip(Tooltip::text("File encoding")),
            )
            .child(
                select(
                    "editor-status-language",
                    language_label(&status.language).to_string(),
                    widths.language,
                    138.,
                )
                .tooltip(Tooltip::text("Select language mode"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &muxus_ui::gpui_kit::MouseDownEvent, _, cx| {
                        this.status_menu = Some((StatusMenu::Language, event.position));
                        cx.notify();
                    }),
                ),
            )
    }

    fn render_status_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (menu_kind, position) = self.status_menu?;
        let status = self.status_text(cx)?;
        let entity = cx.entity().downgrade();
        let mut items: Vec<AnyElement> = Vec::new();
        match menu_kind {
            StatusMenu::Indentation => {
                for (index, (label_text, choice)) in [
                    ("Tabs", None),
                    ("Spaces: 2", Some(2)),
                    ("Spaces: 4", Some(4)),
                    ("Spaces: 8", Some(8)),
                ]
                .into_iter()
                .enumerate()
                {
                    let selected = match choice {
                        None => status.hard_tabs,
                        Some(size) => !status.hard_tabs && status.tab_size == size,
                    };
                    items.push(
                        MenuItem::new(
                            ElementId::NamedInteger("indent".into(), index as u64),
                            label_text,
                        )
                        .dense()
                        .selected(selected)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.status_menu = None;
                            this.set_indentation(choice, cx);
                        }))
                        .into_any_element(),
                    );
                }
            }
            StatusMenu::LineEnding => {
                for (index, crlf) in [false, true].into_iter().enumerate() {
                    items.push(
                        MenuItem::new(
                            ElementId::NamedInteger("eol".into(), index as u64),
                            if crlf { "CRLF" } else { "LF" },
                        )
                        .dense()
                        .selected(status.crlf == crlf)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.status_menu = None;
                            this.set_line_ending(crlf, window, cx);
                        }))
                        .into_any_element(),
                    );
                }
            }
            StatusMenu::Language => {
                for (index, (id, name)) in language_options().iter().enumerate() {
                    let id = *id;
                    items.push(
                        MenuItem::new(
                            ElementId::NamedInteger("language".into(), index as u64),
                            *name,
                        )
                        .dense()
                        .selected(status.language == id)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.status_menu = None;
                            this.set_language(id, cx);
                        }))
                        .into_any_element(),
                    );
                }
            }
        }
        let content = menu::paper(theme)
            .id("editor-status-menu")
            .max_h(px(320.))
            .overflow_y_scroll()
            .children(items);
        Some(
            menu::popup_at(
                position,
                muxus_ui::gpui_kit::Anchor::BottomLeft,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        this.status_menu = None;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }
}

/// The status bar selects' natural widths.
#[derive(Clone, Copy)]
struct SelectWidths {
    indent: f32,
    eol: f32,
    language: f32,
}

/// What the status bar shows for the file in front.
struct StatusLine {
    line: usize,
    column: usize,
    /// Errors and warnings.
    problems: (usize, usize),
    selected: usize,
    tab_size: usize,
    hard_tabs: bool,
    crlf: bool,
    wrap: bool,
    language: String,
}

trait StatusStyle: Sized {
    fn when_wrap(self, on: bool, color: muxus_ui::gpui_kit::Hsla) -> Self;
    fn when_disabled(self, disabled: bool) -> Self;
    fn when_hoverable(self, hoverable: bool, color: muxus_ui::gpui_kit::Hsla) -> Self;
}

impl StatusStyle for muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    fn when_wrap(self, on: bool, color: muxus_ui::gpui_kit::Hsla) -> Self {
        if on { self.bg(color) } else { self }
    }

    fn when_disabled(self, disabled: bool) -> Self {
        if disabled {
            self.opacity(0.55).cursor_default()
        } else {
            self
        }
    }

    fn when_hoverable(self, hoverable: bool, color: muxus_ui::gpui_kit::Hsla) -> Self {
        if hoverable {
            self.cursor_pointer().hover(move |s| s.bg(color))
        } else {
            self
        }
    }
}

impl Render for RemoteEditorWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let terminal_shown = self.options.terminal_shown;
        let active_path = self.options.active_path.clone();
        self.apply_reveal(window, cx);
        self.apply_center(window, cx);
        if let Some(path) = &active_path
            && let Some(document) = self.documents.get(path)
        {
            let editor = document.editor.clone();
            // The highlighter parsed a newly set grammar while the editor rendered: the
            // problems follow that parse.
            let reparsed =
                document.features.probe_moved() && document.analysis.is_none() && !document.loading;
            self.style_editor(path, &editor, cx);
            if reparsed {
                self.analyze(path, cx);
            }
            // The text ends where the minimap starts (Monaco's content width).
            if let Some(document) = self.documents.get(path) {
                let right = Pixels::from(document.minimap_room.get() + RULER_WIDTH);
                editor.update(cx, |state, _| {
                    state.set_editor_paddings(Edges {
                        top: px(EDITOR_PADDING_TOP),
                        right,
                        bottom: px(EDITOR_PADDING_BOTTOM),
                        left: px(EDITOR_PADDING_LEFT),
                    });
                });
            }
        }
        let root = div()
            .id("remote-editor")
            .key_context("RemoteEditor")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // Arrow keys move along the strip when it has focus.
                if this.focus.is_focused(window)
                    && this.strip_key(event.keystroke.key.as_str(), window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .min_w_0()
            .bg(p.background_default)
            .font_family(fonts::UI)
            .text_color(p.text.primary)
            .child(self.render_strip(&theme, cx));
        let mut root = Self::suggest_keys(root, cx);
        root = if terminal_shown {
            root.flex_none()
        } else {
            root.size_full()
        };
        // A tab that is not text: everything below the strip is its view's.
        let foreign = active_path
            .as_ref()
            .filter(|_| !terminal_shown)
            .and_then(|path| self.foreign.get(path))
            .map(|open| open.tab.view.clone());
        if let Some(view) = foreign {
            root = root.child(div().flex_1().min_h_0().flex().flex_col().child(view));
            if let Some(dialog) = self.dialogs.render(QUEUE, window, cx) {
                root = root.child(dialog);
            }
            return root;
        }
        if let Some(path) = active_path.clone()
            && !terminal_shown
        {
            root = root.child(self.render_header(&path, &theme, cx));
            if self.documents.get(&path).is_some_and(|doc| doc.conflict) {
                root = root.child(self.render_conflict(&theme, cx));
            }
            if self.documents.get(&path).is_some_and(|doc| doc.loading) {
                root = root.child(super::super::transfer::indeterminate_bar(
                    &theme,
                    "editor-loading",
                ));
            }
        }
        // Hidden rather than dropped behind the terminal: every open file keeps
        // its editor state, and with it the undo history.
        self.sr_follow(cx);
        let sr_tree = self.render_sr_tree(&theme, cx);
        let mut body = div().relative().flex_1().min_h_0().flex().flex_col();
        if terminal_shown {
            body = body.hidden();
        }
        let document = active_path
            .as_ref()
            .and_then(|path| self.documents.get(path));
        body = match document {
            Some(document) if document.error.is_some() => {
                let available = self.options.source.available();
                let body2 = theme.typography.body2;
                body.items_center()
                    .justify_center()
                    .p(px(24.))
                    .gap(px(12.))
                    .child(
                        paragraph(document.error.clone().unwrap_or_default())
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.error.main),
                    )
                    .child(
                        Button::new("editor-retry", "Try again")
                            .start_icon("Refresh")
                            .disabled(!available)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(path) = this.options.active_path.clone() {
                                    this.load(path, window, cx);
                                }
                            })),
                    )
            }
            Some(document) if !document.loading => {
                let app = theme.app;
                let colors = MonacoColors::for_theme(app);
                let mut overlay = document.features.overlay_data(&document.editor, app, cx);
                overlay.minimap_room = Some(document.minimap_room.clone());
                overlay.previewed_lines = self
                    .goto
                    .as_ref()
                    .filter(|goto| Some(&goto.path) == active_path.as_ref())
                    .and_then(|goto| goto.target.line)
                    .map(|line| (line - 1, line - 1))
                    .or_else(|| {
                        active_path
                            .as_ref()
                            .and_then(|path| self.goto_symbol_lines(path))
                    });
                let frame = EditorFrame {
                    padding_top: px(EDITOR_PADDING_TOP),
                    padding_bottom: px(EDITOR_PADDING_BOTTOM),
                    padding_left: px(EDITOR_PADDING_LEFT),
                    font_size: px(13.),
                };
                let minimap_frame = MinimapFrame {
                    padding_top: f32::from(frame.padding_top),
                    padding_bottom: f32::from(frame.padding_bottom),
                    content_left: content_left(&frame, overlay.line_count, window),
                    char_width: char_width(&frame, window),
                    scrollbar_width: RULER_WIDTH,
                };
                let minimap = minimap_layer(
                    document.editor.clone(),
                    document.minimap.clone(),
                    Rc::new(document.features.minimap_data(document.tab_size)),
                    minimap_frame,
                    app,
                );
                let problem_widget = self.render_problem_widget(frame, app, window, cx);
                let hover = self.render_hover(app, cx);
                let snippet_stops = self.snippet_layer(document, frame, overlay.line_count, app);
                let suggestions = self.render_suggest(app, window, cx);
                let sticky = structure::sticky_layer(cx.entity(), frame, app);
                let hints = hint_layer(
                    document.editor.clone(),
                    document.features.hint_starts(),
                    frame,
                    overlay.line_count,
                    document.minimap_room.get() + RULER_WIDTH,
                    app,
                );
                body.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .child(
                            div()
                                .id("remote-editor-text")
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .on_mouse_move(cx.listener(
                                    |this, event: &MouseMoveEvent, _, cx| {
                                        this.hover_pointer(event.position, cx);
                                    },
                                ))
                                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                                    if !*over {
                                        this.hover_left(cx);
                                    }
                                }))
                                // A click in the text closes the suggestions.
                                .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                                    this.suggest_cancel(false, cx);
                                }))
                                .bg(colors.background)
                                .font_family(fonts::MONO)
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .text_color(colors.foreground)
                                // Under the text: the current line's box and the overview ruler;
                                // over the gutter: the line box's gutter part.
                                .child(box_probe(document.text_box.clone()))
                                .child(under_text_layer(
                                    document.editor.clone(),
                                    overlay.clone(),
                                    frame,
                                    app,
                                ))
                                .children(snippet_stops)
                                .child(Editor::new(&document.editor))
                                .child(gutter_layer(document.editor.clone(), overlay, frame, app))
                                .child(hints)
                                .children(problem_widget)
                                // Over the text and under the minimap, as Monaco stacks them.
                                .child(sticky)
                                .child(minimap)
                                .children(hover)
                                .children(self.render_goto_line(&theme))
                                .children(self.render_goto_symbol(&theme, cx))
                                .children(suggestions),
                        )
                        .children(sr_tree),
                )
                .child(self.render_status(&theme, window, cx))
            }
            _ => {
                body.items_center()
                    .justify_center()
                    .bg(alpha(p.background_paper, 0.35))
                    .children(document.is_some_and(|doc| doc.loading).then(|| {
                        CircularProgress::new("editor-loading-spinner", 22., p.primary.main)
                    }))
            }
        };
        root = root.child(body);
        if let Some(menu) = self.render_status_menu(&theme, cx) {
            root = root.child(menu);
        }
        if let Some(menu) = self.render_sr_menu(&theme, cx) {
            root = root.child(menu);
        }
        if let Some(dialog) = self.render_sr_goto(&theme, window, cx) {
            root = root.child(dialog);
        }
        if let Some(dialog) = self.dialogs.render(QUEUE, window, cx) {
            root = root.child(dialog);
        }
        let _ = relative(1.);
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loaded_document_without_an_error_saves() {
        assert!(savable(true, false, None));
        // A file that could not be read leaves an empty editor behind.
        assert!(!savable(false, false, Some("The file is not UTF-8 text.")));
        assert!(!savable(false, false, None));
        assert!(!savable(false, true, None));
        // A reload that failed keeps the old text, which may no longer match the file.
        assert!(!savable(true, false, Some("No such file")));
        assert!(!savable(true, true, None));
    }

    #[test]
    fn saving_applies_the_documents_line_ending_to_every_line() {
        // Enter in a CRLF file inserts a bare newline.
        assert_eq!(with_line_endings("a\r\nb\nc\r\n", true), "a\r\nb\r\nc\r\n");
        assert_eq!(with_line_endings("a\r\nb", true), "a\r\nb");
        assert_eq!(with_line_endings("a\r\nb\r\nc\n", false), "a\nb\nc\n");
        assert_eq!(with_line_endings("a\nb", false), "a\nb");
        // A lone carriage return is not a line ending the setting covers.
        assert_eq!(with_line_endings("a\rb\n", true), "a\rb\r\n");
        assert_eq!(with_line_endings("a\rb\n", false), "a\rb\n");
    }
}
