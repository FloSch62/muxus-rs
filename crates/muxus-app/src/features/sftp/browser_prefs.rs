//! The file browser's three preferences: the view of every browser (`fileBrowserView`), the
//! click that opens (`fileBrowserOpenGesture`) and whether a second side is shown
//! (`fileBrowserLocalSide`), read from and written to the fields the preferences store has
//! for them.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::state as stored;

use super::view::{FileBrowserView, FileOpenGesture};

/// How every file browser lays a folder out.
pub fn file_browser_view(prefs: &PrefsState) -> FileBrowserView {
    match prefs.file_browser_view {
        stored::FileBrowserView::Details => FileBrowserView::Details,
        stored::FileBrowserView::Tree => FileBrowserView::Tree,
        stored::FileBrowserView::Icons => FileBrowserView::Icons,
        stored::FileBrowserView::LargeIcons => FileBrowserView::LargeIcons,
    }
}

pub fn set_file_browser_view(prefs: &mut PrefsState, view: FileBrowserView) {
    prefs.file_browser_view = match view {
        FileBrowserView::Details => stored::FileBrowserView::Details,
        FileBrowserView::Tree => stored::FileBrowserView::Tree,
        FileBrowserView::Icons => stored::FileBrowserView::Icons,
        FileBrowserView::LargeIcons => stored::FileBrowserView::LargeIcons,
    };
}

/// Whether a file or folder opens on a single click or on a double-click.
pub fn file_open_gesture(prefs: &PrefsState) -> FileOpenGesture {
    match prefs.file_browser_open_gesture {
        stored::FileOpenGesture::Click => FileOpenGesture::Click,
        stored::FileOpenGesture::DoubleClick => FileOpenGesture::DoubleClick,
    }
}

pub fn set_file_open_gesture(prefs: &mut PrefsState, gesture: FileOpenGesture) {
    prefs.file_browser_open_gesture = match gesture {
        FileOpenGesture::Click => stored::FileOpenGesture::Click,
        FileOpenGesture::DoubleClick => stored::FileOpenGesture::DoubleClick,
    };
}

/// Whether a second side is shown beside a session's files.
pub fn shows_second_side(prefs: &PrefsState) -> bool {
    prefs.file_browser_local_side
}

pub fn set_second_side(prefs: &mut PrefsState, shown: bool) {
    prefs.file_browser_local_side = shown;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_as_upstream_does() {
        let prefs = PrefsState::default();
        assert_eq!(file_browser_view(&prefs), FileBrowserView::Details);
        assert_eq!(file_open_gesture(&prefs), FileOpenGesture::Click);
        assert!(!shows_second_side(&prefs));
    }

    #[test]
    fn are_kept_under_the_names_and_values_of_the_client() {
        let mut prefs = PrefsState::default();
        set_file_browser_view(&mut prefs, FileBrowserView::LargeIcons);
        set_file_open_gesture(&mut prefs, FileOpenGesture::DoubleClick);
        set_second_side(&mut prefs, true);
        let stored = prefs.to_json_map();
        assert_eq!(stored["fileBrowserView"], "large-icons");
        assert_eq!(stored["fileBrowserOpenGesture"], "double-click");
        assert_eq!(stored["fileBrowserLocalSide"], true);
        let read = PrefsState::from_json_map(&stored);
        assert_eq!(file_browser_view(&read), FileBrowserView::LargeIcons);
        assert_eq!(file_open_gesture(&read), FileOpenGesture::DoubleClick);
        assert!(shows_second_side(&read));
    }

    #[test]
    fn take_a_value_they_do_not_know_for_none() {
        let stored = serde_json::json!({
            "fileBrowserView": "columns",
            "fileBrowserOpenGesture": "hover",
            "fileBrowserLocalSide": "yes",
        });
        let prefs = PrefsState::from_json_map(stored.as_object().unwrap());
        assert_eq!(file_browser_view(&prefs), FileBrowserView::Details);
        assert_eq!(file_open_gesture(&prefs), FileOpenGesture::Click);
        assert!(!shows_second_side(&prefs));
    }

    #[test]
    fn every_view_survives_the_store() {
        for view in FileBrowserView::ALL {
            let mut prefs = PrefsState::default();
            set_file_browser_view(&mut prefs, view);
            assert_eq!(prefs.to_json_map()["fileBrowserView"], view.id());
            assert_eq!(file_browser_view(&prefs), view);
        }
    }
}
