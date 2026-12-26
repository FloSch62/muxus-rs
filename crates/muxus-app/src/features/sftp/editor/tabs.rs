//! `client/src/editor-tabs.ts`: the files open in an editor strip, kept free of the view so
//! the rules can be tested. A file opened by a single click is only being looked at: it sits
//! in a tab the next such file takes over, so clicking through a folder does not leave a tab
//! behind for every file. Opening it for good, or changing it, keeps it.

/// The files of one strip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorTabs {
    pub paths: Vec<String>,
    pub active: Option<String>,
    /// The file that is only being looked at; the next one opened that way replaces it.
    pub preview: Option<String>,
}

/// A one-based location requested when opening a file: the one a tab keeps for its editor.
pub use crate::state::tab_state::EditorPosition;

impl EditorTabs {
    /// Open `path` and bring it to the front. With `preview`, it takes the tab of the file
    /// that was only being looked at, where there is one. A file that is open already stays
    /// where it is, and opening it for good keeps it.
    pub fn open(&mut self, path: &str, preview: bool) {
        if self.paths.iter().any(|open| open == path) {
            if !preview && self.preview.as_deref() == Some(path) {
                self.preview = None;
            }
            self.active = Some(path.to_owned());
            return;
        }
        let replaced = if preview {
            self.preview
                .as_ref()
                .and_then(|looked_at| self.paths.iter().position(|open| open == looked_at))
        } else {
            None
        };
        match replaced {
            Some(index) => {
                self.paths[index] = path.to_owned();
                self.preview = Some(path.to_owned());
            }
            None => {
                self.paths.push(path.to_owned());
                if preview {
                    self.preview = Some(path.to_owned());
                }
            }
        }
        self.active = Some(path.to_owned());
    }

    /// Keep the file that was only being looked at, as an edit or a double-click does.
    /// Whether anything changed.
    pub fn keep(&mut self, path: &str) -> bool {
        if self.preview.as_deref() != Some(path) {
            return false;
        }
        self.preview = None;
        true
    }

    /// Close `path`; the file beside it comes to the front in its place. Whether it was open.
    pub fn close(&mut self, path: &str) -> bool {
        let Some(index) = self.paths.iter().position(|open| open == path) else {
            return false;
        };
        self.paths.remove(index);
        if self.active.as_deref() == Some(path) {
            self.active = self
                .paths
                .len()
                .checked_sub(1)
                .map(|last| self.paths[index.min(last)].clone());
        }
        if self.preview.as_deref() == Some(path) {
            self.preview = None;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Open files one after the other; a name ending in `?` is only looked at.
    fn opened(files: &[&str]) -> EditorTabs {
        let mut tabs = EditorTabs::default();
        for file in files {
            match file.strip_suffix('?') {
                Some(looked_at) => tabs.open(looked_at, true),
                None => tabs.open(file, false),
            }
        }
        tabs
    }

    fn tabs(paths: &[&str], active: Option<&str>, preview: Option<&str>) -> EditorTabs {
        EditorTabs {
            paths: paths.iter().map(|path| path.to_string()).collect(),
            active: active.map(str::to_owned),
            preview: preview.map(str::to_owned),
        }
    }

    #[test]
    fn opens_each_file_for_good_in_a_tab_of_its_own() {
        assert_eq!(opened(&["a", "b"]), tabs(&["a", "b"], Some("b"), None));
    }

    #[test]
    fn shows_a_file_that_is_only_looked_at_in_a_tab_the_next_one_takes_over() {
        assert_eq!(opened(&["a?"]), tabs(&["a"], Some("a"), Some("a")));
        assert_eq!(
            opened(&["a?", "b?", "c?"]),
            tabs(&["c"], Some("c"), Some("c"))
        );
    }

    #[test]
    fn takes_that_tab_over_where_it_is_between_the_files_that_stay() {
        assert_eq!(
            opened(&["a", "b?", "c", "d?"]),
            tabs(&["a", "d", "c"], Some("d"), Some("d"))
        );
    }

    #[test]
    fn leaves_the_file_that_is_only_looked_at_alone_when_another_is_opened_for_good() {
        assert_eq!(
            opened(&["a?", "b"]),
            tabs(&["a", "b"], Some("b"), Some("a"))
        );
    }

    #[test]
    fn keeps_a_file_that_is_opened_for_good_after_it_was_looked_at() {
        assert_eq!(opened(&["a?", "a"]), tabs(&["a"], Some("a"), None));
        assert_eq!(
            opened(&["a?", "a", "b?"]),
            tabs(&["a", "b"], Some("b"), Some("b"))
        );
    }

    #[test]
    fn brings_a_file_that_is_open_already_to_the_front_as_it_is() {
        // Looking at a file that stays does not make it one that goes.
        assert_eq!(
            opened(&["a", "b", "a?"]),
            tabs(&["a", "b"], Some("a"), None)
        );
        // Nor does it give up the tab of the one that was looked at before.
        assert_eq!(
            opened(&["a", "b?", "a?"]),
            tabs(&["a", "b"], Some("a"), Some("b"))
        );
        assert_eq!(opened(&["a?", "a?"]), tabs(&["a"], Some("a"), Some("a")));
    }

    #[test]
    fn keeps_the_file_that_is_only_looked_at_when_told_to_and_no_other() {
        let mut looked_at = opened(&["a?"]);
        assert!(looked_at.keep("a"));
        assert_eq!(looked_at, tabs(&["a"], Some("a"), None));
        let mut two = opened(&["a", "b?"]);
        let before = two.clone();
        assert!(!two.keep("a"));
        assert!(!two.keep("missing"));
        assert_eq!(two, before);
    }

    #[test]
    fn closes_a_file_and_brings_the_one_beside_it_to_the_front() {
        let mut last = opened(&["a", "b", "c"]);
        last.close("c");
        assert_eq!(last, tabs(&["a", "b"], Some("b"), None));
        let mut middle = opened(&["a", "b", "c"]);
        middle.open("b", false);
        middle.close("b");
        assert_eq!(middle, tabs(&["a", "c"], Some("c"), None));
        let mut only = opened(&["a"]);
        only.close("a");
        assert_eq!(only, tabs(&[], None, None));
    }

    #[test]
    fn leaves_the_front_file_in_front_when_another_is_closed() {
        let mut files = opened(&["a", "b", "c"]);
        files.close("a");
        assert_eq!(files, tabs(&["b", "c"], Some("c"), None));
    }

    #[test]
    fn forgets_a_closed_file_was_only_looked_at_so_the_next_one_gets_a_tab_of_its_own() {
        let mut closed = opened(&["a", "b?"]);
        closed.close("b");
        assert_eq!(closed, tabs(&["a"], Some("a"), None));
        closed.open("c", true);
        assert_eq!(closed, tabs(&["a", "c"], Some("c"), Some("c")));
    }

    #[test]
    fn ignores_a_file_that_is_not_open() {
        let mut files = opened(&["a"]);
        let before = files.clone();
        assert!(!files.close("missing"));
        assert_eq!(files, before);
    }
}
