//! Tabs of the editor's strip that are not text: a comparison from source control
//! (`GitDiffView`), a picture or a font shown as itself, the page that offers a file the
//! editor turned down to other programs (`FilePreview`, `FileFallback`).
//!
//! In the client the workspace imports those components. Here they belong to other features,
//! so a feature registers a [`ForeignTabKind`] and the workspace mounts its view below the
//! strip without knowing what it shows. Such a tab has no text: it is never unsaved, and the
//! text editor does not count it among its files.

use std::rc::Rc;

use muxus_session::ApiError;
use muxus_ui::gpui_kit::{AnyView, App, FocusHandle, Global, WeakEntity, Window};

use super::workspace::{EditorSource, RemoteEditorWorkspace};

/// What the strip shows for a tab that is not a file's text (`entryName`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignTabLabel {
    /// The entry's name: a comparison's title.
    pub name: String,
    /// What hovering it says; the path without one.
    pub tooltip: Option<String>,
    /// The file name whose type icon the entry shows.
    pub icon_name: String,
}

/// A tab to open.
pub struct ForeignTabRequest {
    /// The terminal tab (or SFTP window) the editor belongs to.
    pub tab_id: String,
    /// The strip entry: a file's path, or what the kind encoded in its place.
    pub path: String,
    pub source: EditorSource,
    /// The answer of the server that would not hand the file out as text, where the tab stands
    /// in for a file the editor turned down.
    pub refused: Option<ApiError>,
    pub host: ForeignTabHost,
}

/// An open tab: everything below the strip is the view's, its header included.
pub struct ForeignTab {
    pub view: AnyView,
    /// Takes the keyboard when the tab comes to the front.
    pub focus: Option<FocusHandle>,
}

/// A kind of tab the editor hosts.
pub trait ForeignTabKind {
    /// Whether the strip entry `path` is shown by this kind instead of as text.
    fn claims(&self, path: &str, source: &EditorSource) -> bool;

    /// Whether this kind stands in for a file the text editor could not open: `error` is the
    /// server's answer (`editorRefusal`).
    fn takes_refused(&self, _path: &str, _error: &ApiError) -> bool {
        false
    }

    /// The strip's entry; a file's name and path without one.
    fn label(&self, _path: &str) -> Option<ForeignTabLabel> {
        None
    }

    /// Whether the entry can also be opened as text (`format.text`): the view then offers
    /// **Edit as text** through its host, and the text's header **Show preview**.
    fn also_text(&self, _path: &str) -> bool {
        false
    }

    fn open(&self, request: ForeignTabRequest, window: &mut Window, cx: &mut App) -> ForeignTab;
}

#[derive(Default)]
struct ForeignTabKinds(Vec<Rc<dyn ForeignTabKind>>);

impl Global for ForeignTabKinds {}

/// Let the editors host a kind of tab. Kinds are asked in the order they were registered.
pub fn register_foreign_tab_kind(kind: Rc<dyn ForeignTabKind>, cx: &mut App) {
    cx.default_global::<ForeignTabKinds>().0.push(kind);
}

/// The kind that shows `path`.
pub(super) fn kind_for(
    path: &str,
    source: &EditorSource,
    cx: &App,
) -> Option<Rc<dyn ForeignTabKind>> {
    cx.try_global::<ForeignTabKinds>()?
        .0
        .iter()
        .find(|kind| kind.claims(path, source))
        .cloned()
}

/// The kind that stands in for a file the server would not hand out as text.
pub(super) fn kind_for_refused(
    path: &str,
    error: &ApiError,
    cx: &App,
) -> Option<Rc<dyn ForeignTabKind>> {
    cx.try_global::<ForeignTabKinds>()?
        .0
        .iter()
        .find(|kind| kind.takes_refused(path, error))
        .cloned()
}

/// What a hosted view asks of the editor around it.
#[derive(Clone)]
pub struct ForeignTabHost {
    pub(super) workspace: WeakEntity<RemoteEditorWorkspace>,
    pub(super) path: String,
}

impl ForeignTabHost {
    /// The strip entry the view was opened for.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Close the tab (`close(activePath)`).
    pub fn close(&self, window: &mut Window, cx: &mut App) {
        let path = self.path.clone();
        let _ = self
            .workspace
            .update(cx, |workspace, cx| workspace.close(path, window, cx));
    }

    /// Open another file beside this tab (`openEditor(tabId, path)`).
    pub fn open_file(&self, path: &str, cx: &mut App) {
        let _ = self
            .workspace
            .update(cx, |workspace, cx| workspace.open_beside(path, cx));
    }

    /// Show the entry as text instead (**Edit as text**, **Open as text**).
    pub fn show_as_text(&self, window: &mut Window, cx: &mut App) {
        let path = self.path.clone();
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.set_shown_as_text(&path, true, window, cx)
        });
    }

    /// Open the tab anew: ask the file's server again (**Reload**, **Try again**).
    pub fn reload(&self, window: &mut Window, cx: &mut App) {
        let path = self.path.clone();
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.reopen_foreign(&path, window, cx)
        });
    }
}
