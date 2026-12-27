//! The file browser in a window of its own, on a live SFTP connection: the connection it
//! holds, the tab of a file that is only looked at, and the sign-in questions of the
//! window's second side.

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{TestAppContext, WindowHandle};
use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt};
use muxus_app::features::sftp::editor::tabs::EditorTabs;
use muxus_app::features::sftp::file_side::{FileSideEvent, side_store};
use muxus_app::features::sftp::panel::SftpPanelEvent;
use muxus_app::features::sftp::window::{
    SftpWindow, SftpWindowLaunch, SignInDialog, set_sign_in_dialog, window_title,
};
use muxus_core::protocol::AuthPromptInfo;
use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ui::gpui_kit::{AppContext, Context, IntoElement, Render, Window, div};
use support::{Fixture, allow_backend_threads, init_ui};

fn seed(root: &std::path::Path) {
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(root.join(name), name).unwrap();
    }
}

fn start(cx: &mut TestAppContext) -> Fixture {
    let fx = Fixture::start(seed);
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    fx
}

fn open(conn_id: &str, path: &str, cx: &mut TestAppContext) -> WindowHandle<SftpWindow> {
    let launch = SftpWindowLaunch {
        conn_id: conn_id.into(),
        title: "web-01".into(),
        path: path.into(),
    };
    let window = cx.add_window(move |window, cx| SftpWindow::new(launch, window, cx));
    cx.run_until_parked();
    window
}

fn tabs(window: WindowHandle<SftpWindow>, cx: &mut TestAppContext) -> EditorTabs {
    cx.run_until_parked();
    window
        .update(cx, |window, _, _| window.editor_tabs().clone())
        .unwrap()
}

/// What the browser's rows ask for: a file opened for good, or only looked at.
fn ask(window: WindowHandle<SftpWindow>, event: SftpPanelEvent, cx: &mut TestAppContext) {
    window
        .update(cx, |window, _, cx| {
            window.panel().clone().update(cx, |_, cx| cx.emit(event))
        })
        .unwrap();
    cx.run_until_parked();
}

/// The window is called what the client calls it, holds on to the connection of a server,
/// and to none for this computer's files.
#[gpui::test]
fn the_window_holds_the_connection_of_a_server_and_none_for_this_computer(cx: &mut TestAppContext) {
    let fx = start(cx);
    assert_eq!(window_title("web-01"), "web-01 — File browser — Muxus");
    let remote = open(&fx.conn_id, "/", cx);
    assert!(
        remote
            .update(cx, |window, _, _| window.holds_connection())
            .unwrap()
    );
    let here = fx.scratch.path().to_string_lossy().into_owned();
    let local = open(LOCAL_FILES_CONNECTION, &here, cx);
    assert!(
        !local
            .update(cx, |window, _, _| window.holds_connection())
            .unwrap()
    );
}

/// A file opened by one click is only looked at: the next one takes its tab, until it is
/// kept (`openEditorTab`, `keepEditorTab`).
#[gpui::test]
fn a_file_only_looked_at_gives_its_tab_to_the_next_one(cx: &mut TestAppContext) {
    let fx = start(cx);
    let window = open(&fx.conn_id, "/", cx);
    let name = |path: &str| path.to_string();
    ask(window, SftpPanelEvent::PreviewFile(name("/a.txt")), cx);
    ask(window, SftpPanelEvent::PreviewFile(name("/b.txt")), cx);
    let now = tabs(window, cx);
    assert_eq!(now.paths, ["/b.txt"]);
    assert_eq!(now.preview.as_deref(), Some("/b.txt"));
    let editor = window
        .update(cx, |window, _, _| window.workspace().cloned())
        .unwrap()
        .expect("the editor beside the files");
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert_eq!(editor.paths(), ["/b.txt"]);
        assert_eq!(editor.preview_path(), Some("/b.txt"));
    });

    // Kept, as a double click on its tab does: the next file looked at has its own tab.
    editor.update(cx, |editor, cx| editor.keep("/b.txt", cx));
    assert_eq!(tabs(window, cx).preview, None);
    ask(window, SftpPanelEvent::PreviewFile(name("/c.txt")), cx);
    // One opened for good leaves the tab of the file looked at alone.
    ask(window, SftpPanelEvent::OpenFile(name("/a.txt")), cx);
    let now = tabs(window, cx);
    assert_eq!(now.paths, ["/b.txt", "/c.txt", "/a.txt"]);
    assert_eq!(now.preview.as_deref(), Some("/c.txt"));
    assert_eq!(now.active.as_deref(), Some("/a.txt"));
    cx.update(|cx| {
        let editor = editor.read(cx);
        assert_eq!(editor.paths(), ["/b.txt", "/c.txt", "/a.txt"]);
        assert_eq!(editor.preview_path(), Some("/c.txt"));
    });
    // Opening the file looked at for good keeps it.
    ask(window, SftpPanelEvent::OpenFile(name("/c.txt")), cx);
    assert_eq!(tabs(window, cx).preview, None);
}

struct Blank;

impl Render for Blank {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A host the window's second side connects to signs in through the window's own
/// questions: one at a time, oldest first, and one taken back leaves without an answer.
#[gpui::test]
fn the_second_side_asks_its_sign_in_questions_in_the_window(cx: &mut TestAppContext) {
    type Shown = Rc<RefCell<Vec<(DialPrompt, async_channel::Sender<DialAnswer>)>>>;

    let fx = start(cx);
    let shown = Shown::default();
    let sink = shown.clone();
    cx.update(|cx| {
        set_sign_in_dialog(
            Rc::new(move |prompt, reply, _, cx| {
                sink.borrow_mut().push((prompt, reply));
                let view = cx.new(|_| Blank);
                let answers = cx.observe(&view, |_, _| {});
                SignInDialog {
                    view: view.into(),
                    answers,
                }
            }),
            cx,
        )
    });
    let window = open(&fx.conn_id, "/", cx);
    let store = window
        .update(cx, |_, window, cx| side_store(window, cx))
        .unwrap();
    let question = |label: &str| {
        DialPrompt::Auth(AuthPromptInfo {
            name: Some(label.into()),
            ..AuthPromptInfo::default()
        })
    };
    let (first, first_answer) = async_channel::bounded(1);
    let (second, second_answer) = async_channel::bounded(1);
    store.update(cx, |_, cx| {
        for (key, label, reply) in [
            ("file-side:1", "one", first),
            ("file-side:2", "two", second),
        ] {
            cx.emit(FileSideEvent::Prompt {
                key: key.into(),
                prompt: question(label),
                reply,
            });
        }
    });
    cx.run_until_parked();
    let state = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        window
            .update(cx, |window, _, _| {
                (window.sign_in_questions().len(), window.shows_sign_in())
            })
            .unwrap()
    };
    assert_eq!(state(cx), (2, true));
    assert_eq!(shown.borrow().len(), 1);
    assert_eq!(shown.borrow()[0].0, question("one"));

    // Answered: the answer goes to the sign-in that asked, and the next question is on.
    shown.borrow()[0]
        .1
        .try_send(DialAnswer::Auth(None))
        .unwrap();
    assert_eq!(state(cx), (1, true));
    assert_eq!(first_answer.try_recv(), Ok(DialAnswer::Auth(None)));
    assert_eq!(shown.borrow().len(), 2);
    assert_eq!(shown.borrow()[1].0, question("two"));

    // Taken back by its sign-in: off the screen, with no answer.
    store.update(cx, |_, cx| {
        cx.emit(FileSideEvent::Withdraw {
            key: "file-side:2".into(),
        })
    });
    assert_eq!(state(cx), (0, false));
    assert!(second_answer.try_recv().is_err());
    assert!(second_answer.is_closed());
}
