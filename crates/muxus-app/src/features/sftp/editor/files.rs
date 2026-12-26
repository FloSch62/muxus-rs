//! `client/src/editor-files.ts`: where the editor reads a file, and a file asked for ahead
//! of the editor: at the press of the mouse button rather than at its release. On a slow link
//! that head start is most of what a click costs.
//!
//! The client reads over HTTP and remembers a read ahead by its address; here a read is a
//! call into the backend, remembered by the source and the path.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::time::Duration;

use muxus_core::api::EditorFileResponse;
use muxus_session::ApiError;
use muxus_ui::gpui_kit::{App, Task};

use super::super::services::services;
use super::workspace::{EditorSource, read_file};

/// How long a read nobody asked for is kept: a press that became a drag, or a file open
/// already.
const READ_AHEAD_KEPT: Duration = Duration::from_millis(2_000);
/// A larger file takes longer to arrive than the head start is worth, and costs more when it
/// is not wanted.
pub const READ_AHEAD_MAX_BYTES: u64 = 512 * 1024;

/// The reads under way ahead of the editor, by what they read. Dropping a read gives it up.
pub struct ReadAheads<K, R> {
    ahead: HashMap<K, (u64, R)>,
    started: u64,
}

impl<K, R> Default for ReadAheads<K, R> {
    fn default() -> Self {
        Self {
            ahead: HashMap::new(),
            started: 0,
        }
    }
}

impl<K: Hash + Eq, R> ReadAheads<K, R> {
    /// Start reading a file the editor is about to be asked for, unless that is under way.
    /// Returns the read's ticket, to [`give_up`](Self::give_up) with once the head start
    /// ran out.
    pub fn start(&mut self, key: K, read: impl FnOnce() -> R) -> Option<u64> {
        if self.ahead.contains_key(&key) {
            return None;
        }
        self.started += 1;
        self.ahead.insert(key, (self.started, read()));
        Some(self.started)
    }

    /// Take over the read already under way for a file. It is used once: a later open or a
    /// reload reads the file afresh.
    pub fn claim(&mut self, key: &K) -> Option<R> {
        self.ahead.remove(key).map(|(_, read)| read)
    }

    /// Nobody took the read with this ticket: let go of it. A read the editor has taken is
    /// no longer here to give up, however long it takes.
    pub fn give_up(&mut self, key: &K, ticket: u64) -> Option<R> {
        match self.ahead.get(key) {
            Some((started, _)) if *started == ticket => self.claim(key),
            _ => None,
        }
    }
}

type FileRead = Task<Result<EditorFileResponse, ApiError>>;

thread_local! {
    static AHEAD: RefCell<ReadAheads<(EditorSource, String), FileRead>> =
        RefCell::new(ReadAheads::default());
}

fn read(source: &EditorSource, path: &str, cx: &mut App) -> FileRead {
    let backend = services(cx).backend;
    let (source, path) = (source.clone(), path.to_owned());
    cx.spawn(async move |_| read_file(&backend, &source, &path).await)
}

/// Start reading a file the editor is about to be asked for (`readEditorFileAhead`). The file
/// browser calls this when the button goes down on a text file of at most
/// [`READ_AHEAD_MAX_BYTES`].
pub fn read_editor_file_ahead(source: &EditorSource, path: &str, cx: &mut App) {
    let key = (source.clone(), path.to_owned());
    let started = AHEAD.with(|ahead| {
        // The read starts outside the borrow: starting it runs the backend's code.
        if ahead.borrow().ahead.contains_key(&key) {
            return None;
        }
        let task = read(source, path, cx);
        ahead.borrow_mut().start(key.clone(), || task)
    });
    let Some(ticket) = started else {
        return;
    };
    let timer = cx.background_executor().timer(READ_AHEAD_KEPT);
    cx.spawn(async move |_| {
        timer.await;
        // Whoever takes the read hears how it ended; a read nobody takes fails to no one.
        drop(AHEAD.with(|ahead| ahead.borrow_mut().give_up(&key, ticket)));
    })
    .detach();
}

/// Read a file for the editor, taking over the read already under way for it
/// (`readEditorFile`).
pub fn read_editor_file(source: &EditorSource, path: &str, cx: &mut App) -> FileRead {
    let key = (source.clone(), path.to_owned());
    match AHEAD.with(|ahead| ahead.borrow_mut().claim(&key)) {
        Some(started) => started,
        None => read(source, path, cx),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    /// A read that says when it was given up.
    struct Read {
        content: &'static str,
        dropped: Rc<Cell<bool>>,
    }

    impl Drop for Read {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    struct Reader {
        reads: ReadAheads<(EditorSource, String), Read>,
        asked: usize,
    }

    impl Reader {
        fn new() -> Self {
            Self {
                reads: ReadAheads::default(),
                asked: 0,
            }
        }

        fn key() -> (EditorSource, String) {
            (
                EditorSource::Sftp(Some("conn-1".into())),
                "/etc/hosts".into(),
            )
        }

        fn ahead(&mut self, content: &'static str) -> (Option<u64>, Rc<Cell<bool>>) {
            let dropped = Rc::new(Cell::new(false));
            let flag = dropped.clone();
            let asked = &mut self.asked;
            let ticket = self.reads.start(Self::key(), || {
                *asked += 1;
                Read {
                    content,
                    dropped: flag,
                }
            });
            (ticket, dropped)
        }

        /// `readEditorFile`: the read under way, or a new one.
        fn read(&mut self, afresh: &'static str) -> &'static str {
            match self.reads.claim(&Self::key()) {
                Some(started) => started.content,
                None => {
                    self.asked += 1;
                    afresh
                }
            }
        }
    }

    #[test]
    fn remembers_a_read_by_the_session_a_remote_file_is_on_or_this_computer() {
        let mut reads: ReadAheads<(EditorSource, String), u8> = ReadAheads::default();
        let remote = (
            EditorSource::Sftp(Some("conn-1".into())),
            "/etc/my hosts".to_string(),
        );
        let other = (
            EditorSource::Sftp(Some("conn-2".into())),
            "/etc/my hosts".to_string(),
        );
        let local = (EditorSource::Local, r"C:\notes.txt".to_string());
        assert!(reads.start(remote.clone(), || 1).is_some());
        assert!(reads.start(local.clone(), || 2).is_some());
        assert_eq!(reads.claim(&other), None);
        assert_eq!(reads.claim(&local), Some(2));
        assert_eq!(reads.claim(&remote), Some(1));
    }

    #[test]
    fn is_handed_to_the_editor_which_then_does_not_ask_again() {
        let mut reader = Reader::new();
        reader.ahead("ahead");
        assert_eq!(reader.read("afresh"), "ahead");
        assert_eq!(reader.asked, 1);
    }

    #[test]
    fn is_asked_for_once_however_often_the_button_is_pressed() {
        let mut reader = Reader::new();
        assert!(reader.ahead("once").0.is_some());
        assert!(reader.ahead("twice").0.is_none());
        assert_eq!(reader.asked, 1);
        assert_eq!(reader.read("afresh"), "once");
    }

    #[test]
    fn is_used_once_a_later_open_or_a_reload_reads_the_file_afresh() {
        let mut reader = Reader::new();
        reader.ahead("ahead");
        assert_eq!(reader.read("afresh"), "ahead");
        assert_eq!(reader.read("afresh"), "afresh");
        assert_eq!(reader.asked, 2);
    }

    #[test]
    fn is_given_up_when_the_editor_does_not_ask_for_it() {
        let mut reader = Reader::new();
        let (ticket, dropped) = reader.ahead("ahead");
        assert!(!dropped.get());
        // The head start ran out.
        drop(reader.reads.give_up(&Reader::key(), ticket.unwrap()));
        assert!(dropped.get());
        // What is opened after that is read afresh.
        assert_eq!(reader.read("later"), "later");
    }

    #[test]
    fn is_not_given_up_once_the_editor_has_it_however_long_it_takes() {
        let mut reader = Reader::new();
        let (ticket, dropped) = reader.ahead("slow");
        let taken = reader.reads.claim(&Reader::key()).unwrap();
        assert!(
            reader
                .reads
                .give_up(&Reader::key(), ticket.unwrap())
                .is_none()
        );
        assert!(!dropped.get());
        assert_eq!(taken.content, "slow");
    }

    #[test]
    fn a_later_press_is_not_given_up_by_the_timer_of_an_earlier_one() {
        let mut reader = Reader::new();
        let (first, _) = reader.ahead("first");
        assert_eq!(reader.read("afresh"), "first");
        let (_, dropped) = reader.ahead("second");
        assert!(
            reader
                .reads
                .give_up(&Reader::key(), first.unwrap())
                .is_none()
        );
        assert!(!dropped.get());
    }

    #[test]
    fn reads_without_one_when_the_editor_is_asked_first() {
        let mut reader = Reader::new();
        assert_eq!(reader.read("plain"), "plain");
        assert_eq!(reader.asked, 1);
    }

    #[test]
    fn is_for_files_that_arrive_within_the_head_start() {
        assert_eq!(READ_AHEAD_MAX_BYTES, 512 * 1024);
    }
}
