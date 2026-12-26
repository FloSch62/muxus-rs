//! The file browser's three preferences: the view of every browser (`fileBrowserView`), the
//! click that opens (`fileBrowserOpenGesture`) and whether a second side is shown
//! (`fileBrowserLocalSide`).
//!
//! The preferences store of this branch has no fields for them yet, so they are read from and
//! written to the keys it keeps without knowing them, under their upstream names and values.
//! Once the store has the fields, [`tests::the_store_has_no_fields_for_these_yet`] fails, and
//! these six functions go over to the fields.

use muxus_store::prefs::PrefsState;
use serde_json::Value;

use super::view::{FileBrowserView, FileOpenGesture};

pub const VIEW_KEY: &str = "fileBrowserView";
pub const OPEN_GESTURE_KEY: &str = "fileBrowserOpenGesture";
pub const SECOND_SIDE_KEY: &str = "fileBrowserLocalSide";

fn text<'a>(prefs: &'a PrefsState, key: &str) -> Option<&'a str> {
    prefs.extra.get(key).and_then(Value::as_str)
}

/// How every file browser lays a folder out.
pub fn file_browser_view(prefs: &PrefsState) -> FileBrowserView {
    text(prefs, VIEW_KEY)
        .and_then(FileBrowserView::parse)
        .unwrap_or_default()
}

pub fn set_file_browser_view(prefs: &mut PrefsState, view: FileBrowserView) {
    prefs.extra.insert(VIEW_KEY.into(), view.id().into());
}

/// Whether a file or folder opens on a single click or on a double-click.
pub fn file_open_gesture(prefs: &PrefsState) -> FileOpenGesture {
    text(prefs, OPEN_GESTURE_KEY)
        .and_then(FileOpenGesture::parse)
        .unwrap_or_default()
}

pub fn set_file_open_gesture(prefs: &mut PrefsState, gesture: FileOpenGesture) {
    prefs
        .extra
        .insert(OPEN_GESTURE_KEY.into(), gesture.id().into());
}

/// Whether a second side is shown beside a session's files.
pub fn shows_second_side(prefs: &PrefsState) -> bool {
    prefs
        .extra
        .get(SECOND_SIDE_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn set_second_side(prefs: &mut PrefsState, shown: bool) {
    prefs.extra.insert(SECOND_SIDE_KEY.into(), shown.into());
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
        assert_eq!(prefs.extra["fileBrowserView"], "large-icons");
        assert_eq!(prefs.extra["fileBrowserOpenGesture"], "double-click");
        assert_eq!(prefs.extra["fileBrowserLocalSide"], true);
        assert_eq!(file_browser_view(&prefs), FileBrowserView::LargeIcons);
        assert_eq!(file_open_gesture(&prefs), FileOpenGesture::DoubleClick);
        assert!(shows_second_side(&prefs));
    }

    #[test]
    fn take_a_value_they_do_not_know_for_none() {
        let mut prefs = PrefsState::default();
        prefs.extra.insert(VIEW_KEY.into(), "columns".into());
        prefs.extra.insert(OPEN_GESTURE_KEY.into(), "hover".into());
        prefs.extra.insert(SECOND_SIDE_KEY.into(), "yes".into());
        assert_eq!(file_browser_view(&prefs), FileBrowserView::Details);
        assert_eq!(file_open_gesture(&prefs), FileOpenGesture::Click);
        assert!(!shows_second_side(&prefs));
    }

    /// The day this fails the store knows the keys, and this module reads its fields instead:
    /// a known key never reaches `extra`, so reading it there would always find the default.
    #[test]
    fn the_store_has_no_fields_for_these_yet() {
        let stored = serde_json::json!({
            VIEW_KEY: "tree",
            OPEN_GESTURE_KEY: "double-click",
            SECOND_SIDE_KEY: true,
        });
        for key in [VIEW_KEY, OPEN_GESTURE_KEY, SECOND_SIDE_KEY] {
            assert!(!PrefsState::KEYS.contains(&key), "{key}");
        }
        let prefs = PrefsState::from_json_map(stored.as_object().unwrap());
        assert_eq!(file_browser_view(&prefs), FileBrowserView::Tree);
        assert_eq!(file_open_gesture(&prefs), FileOpenGesture::DoubleClick);
        assert!(shows_second_side(&prefs));
    }
}
