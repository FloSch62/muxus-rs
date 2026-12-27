//! The editor's tabs that are a file shown as itself, or the page that stands where a file
//! the editor turned down would be: `FilePreview` and `FileFallback` below the strip of
//! `RemoteEditorWorkspace.tsx`. The editor hosts tabs that are not text by their kind
//! ([`ForeignTabKind`]); this is the kind of the [`FilePreviewPage`].

use std::collections::HashMap;
use std::rc::Rc;

use muxus_session::ApiError;
use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ui::gpui_kit::{App, AppContext, Entity, Global, WeakEntity, Window};

use super::editor::foreign::{
    ForeignTab, ForeignTabKind, ForeignTabRequest, register_foreign_tab_kind,
};
use super::editor::registry::{UnsavedFile, unsaved_files};
use super::editor::workspace::EditorSource;
use super::preview_page::{
    FilePreviewPage, FilePreviewRequest, Hook, PreviewHooks, Refused, also_text, shows_file,
    stands_in_for,
};
use super::services::services;

/// What this module keeps for the whole app.
#[derive(Default)]
struct PreviewTabs {
    registered: bool,
    /// Whose files an editor shows, by the tab (or window) it belongs to, where no tab of the
    /// window says.
    hosts: HashMap<String, String>,
    /// The pages that are open, by their editor and path.
    open: Vec<(String, String, WeakEntity<FilePreviewPage>)>,
}

impl Global for PreviewTabs {}

/// Let the editors show files as themselves. Once is enough; more calls change nothing.
pub fn register_preview_tabs(cx: &mut App) {
    let tabs = cx.default_global::<PreviewTabs>();
    if !tabs.registered {
        tabs.registered = true;
        register_foreign_tab_kind(Rc::new(Previews), cx);
    }
}

/// Say whose files the editor of `tab_id` shows (`hostLabel`), for an editor that belongs
/// to no tab of a window: a file browser window names the session it was opened from. `None`
/// forgets it.
pub fn name_editor_host(tab_id: &str, host: Option<String>, cx: &mut App) {
    let hosts = &mut cx.default_global::<PreviewTabs>().hosts;
    match host {
        Some(host) => hosts.insert(tab_id.to_string(), host),
        None => hosts.remove(tab_id),
    };
}

/// `hostLabel`: the name of the session the editor of `tab_id` belongs to.
fn host_of(tab_id: &str, cx: &App) -> Option<String> {
    cx.try_global::<PreviewTabs>()
        .and_then(|tabs| tabs.hosts.get(tab_id).cloned())
        .or_else(|| {
            services(cx)
                .side
                .read(cx)
                .tabs()
                .iter()
                .find(|tab| tab.id == tab_id)
                .map(|tab| tab.title.clone())
        })
}

/// The page the editor of `tab_id` shows for `path`, while that tab is open.
pub fn open_preview(tab_id: &str, path: &str, cx: &App) -> Option<Entity<FilePreviewPage>> {
    cx.try_global::<PreviewTabs>()?
        .open
        .iter()
        .rev()
        .find(|(tab, file, _)| tab == tab_id && file == path)
        .and_then(|(_, _, page)| page.upgrade())
}

/// Whether `path` is a file's path as the editor writes one, and not what another kind of
/// tab encoded in a path's place (a comparison's `git-diff:`).
fn is_file_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    path.starts_with('/') || path.starts_with("\\\\") || drive
}

/// The unsaved files of the editor of `tab_id`.
fn unsaved_in(tab_id: &str) -> Vec<UnsavedFile> {
    unsaved_files(None)
        .into_iter()
        .filter(|unsaved| unsaved.tab_id == tab_id)
        .map(|unsaved| unsaved.file)
        .collect()
}

struct Previews;

impl ForeignTabKind for Previews {
    fn claims(&self, path: &str, _: &EditorSource) -> bool {
        is_file_path(path) && shows_file(path)
    }

    fn takes_refused(&self, path: &str, error: &ApiError) -> bool {
        is_file_path(path) && stands_in_for(error.code.as_deref())
    }

    fn also_text(&self, path: &str) -> bool {
        also_text(path)
    }

    fn open(&self, request: ForeignTabRequest, _: &mut Window, cx: &mut App) -> ForeignTab {
        let ForeignTabRequest {
            tab_id,
            path,
            source,
            refused,
            host,
        } = request;
        let hook = |run: fn(&super::editor::foreign::ForeignTabHost, &mut Window, &mut App)| {
            let host = host.clone();
            Some(Rc::new(move |window: &mut Window, cx: &mut App| run(&host, window, cx)) as Hook)
        };
        let (saved, asked) = (tab_id.clone(), tab_id.clone());
        let hooks = PreviewHooks {
            show_as_text: hook(|host, window, cx| host.show_as_text(window, cx)),
            // `saveAll`: one file after the other; one that cannot be written comes to the
            // front with the reason.
            save_all: Some(Rc::new(move |_, cx| {
                let files = unsaved_in(&saved);
                cx.spawn(async move |_| {
                    for file in files {
                        if let Some(save) = &file.save {
                            save().await;
                        }
                    }
                })
                .detach();
            })),
            unsaved: Some(Rc::new(move |_| !unsaved_in(&asked).is_empty())),
            // The page of a file the editor turned down asks its server for the text again.
            reload: refused
                .as_ref()
                .and_then(|_| hook(|host, window, cx| host.reload(window, cx))),
            close: hook(|host, window, cx| host.close(window, cx)),
        };
        let conn_id = match source {
            EditorSource::Local => Some(LOCAL_FILES_CONNECTION.to_string()),
            EditorSource::Sftp(conn_id) => conn_id,
        };
        let page = cx.new(|cx| {
            FilePreviewPage::new(
                FilePreviewRequest {
                    conn_id,
                    path: path.clone(),
                    host: host_of(&tab_id, cx),
                    refused: refused.map(|error| Refused {
                        code: error.code,
                        message: error.message,
                    }),
                    hooks,
                },
                cx,
            )
        });
        let tabs = cx.default_global::<PreviewTabs>();
        tabs.open.retain(|(_, _, page)| page.upgrade().is_some());
        tabs.open.push((tab_id, path, page.downgrade()));
        ForeignTab {
            view: page.into(),
            focus: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_file_paths_and_leaves_what_other_tabs_wrote_in_a_paths_place() {
        let previews = Previews;
        let remote = EditorSource::Sftp(Some("c1".into()));
        assert!(previews.claims("/srv/shot.png", &remote));
        assert!(previews.claims("C:\\Users\\me\\shot.png", &EditorSource::Local));
        assert!(previews.claims("\\\\nas\\share\\shot.png", &EditorSource::Local));
        assert!(!previews.claims("/srv/notes.txt", &remote));
        // A comparison of two versions of a picture is a comparison.
        assert!(!previews.claims("git-diff:%7B%22file%22%3A%22shot.png", &remote));
        assert!(previews.also_text("/srv/logo.svg"));
        assert!(!previews.also_text("/srv/shot.png"));
        let answer = |code: Option<&str>| ApiError {
            status: 415,
            message: "This is not a text file.".into(),
            code: code.map(str::to_string),
        };
        assert!(previews.takes_refused("/srv/app.bin", &answer(Some("EDITOR_BINARY_FILE"))));
        assert!(!previews.takes_refused("/srv/app.bin", &answer(Some("SFTP_STATUS"))));
        assert!(!previews.takes_refused("/srv/app.bin", &answer(None)));
    }
}
