//! The remote editor workspace in a headless window, on a live SFTP connection.

use crate::support;

use std::time::Duration;

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Focusable, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext,
    WindowHandle, point, px, size,
};
use muxus_app::features::sftp::dialogs::UnsavedFileChoice;
use muxus_app::features::sftp::editor::foreign::{
    ForeignTab, ForeignTabKind, ForeignTabLabel, ForeignTabRequest, register_foreign_tab_kind,
};
use muxus_app::features::sftp::editor::markers::Severity;
use muxus_app::features::sftp::editor::registry::{remote_editor_tabs, unsaved_files};
use muxus_app::features::sftp::editor::tabs::EditorPosition;
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace, SuggestView,
};
use muxus_app::features::sr_language::connection::SrLanguageStore;
use muxus_app::features::sr_language::connection::testing::FakeLine;
use muxus_core::sr_language::{
    SrLanguageCall, SrLanguageClientMessage, SrLanguageId, SrLanguageServerMessage,
};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, FocusHandle, IntoElement, ParentElement, Render, Window, div,
};
use support::{Fixture, allow_backend_threads, init_ui, settle, wait_until};

/// The window: the editor workspace and a field elsewhere (the file browser's path, the
/// sidebar search) that can take the keyboard.
struct Scene {
    editor: Entity<RemoteEditorWorkspace>,
    elsewhere: FocusHandle,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(self.editor.clone())
    }
}

/// The shell hands the workspace its state on every render. The workspace took the
/// keyboard back each time, so whatever the user typed into another field went into the
/// open file instead (and Ctrl+A, Delete wiped it).
#[gpui::test]
fn the_open_file_takes_the_keyboard_once_not_on_every_sync(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    });
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let conn = fx.conn_id.clone();
    let window = cx.add_window(|window, cx| {
        let mut options = RemoteEditorOptions::new("tab-1", EditorSource::Sftp(Some(conn)));
        options.paths = vec!["/notes.txt".into()];
        options.active_path = Some("/notes.txt".into());
        options.active = true;
        let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
        Scene {
            editor,
            elsewhere: cx.focus_handle(),
        }
    });
    let editor_focused = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, window, cx| {
                !scene.elsewhere.is_focused(window) && window.focused(cx).is_some()
            })
            .unwrap()
    };
    wait_until(
        cx,
        Duration::from_secs(20),
        "the file to load and take focus",
        |cx| editor_focused(cx),
    );

    // The user clicks another field; the shell keeps syncing.
    window
        .update(cx, |scene, window, cx| window.focus(&scene.elsewhere, cx))
        .unwrap();
    for _ in 0..5 {
        window
            .update(cx, |scene, window, cx| {
                scene.editor.update(cx, |editor, cx| {
                    editor.set_active(true, window, cx);
                    editor.set_terminal_shown(false, window, cx);
                })
            })
            .unwrap();
        settle(cx, Duration::from_millis(20));
    }
    assert!(
        window
            .update(cx, |scene, window, _| scene.elsewhere.is_focused(window))
            .unwrap(),
        "the editor took the keyboard back"
    );

    // Coming back to the front (another tab, then this one) takes it again.
    window
        .update(cx, |scene, window, cx| {
            scene.editor.update(cx, |editor, cx| {
                editor.set_active(false, window, cx);
                editor.set_active(true, window, cx);
            })
        })
        .unwrap();
    settle(cx, Duration::from_millis(20));
    assert!(editor_focused(cx));
    let _ = window.update(cx, |scene, _, cx| scene.editor.focus_handle(cx));
}

/// A script with a syntax error: the parse the editor highlights with marks it (once the
/// editor has parsed the newly loaded text), F8 opens the marker widget on it with the
/// cursor there, Shift+F8 stays on the only problem and Escape closes the widget.
#[gpui::test]
fn f8_opens_the_problem_widget_on_a_syntax_error(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("app.js"), "const a = 1;\nfoo(1, 2;\nbar();\n").unwrap();
    });
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let conn = fx.conn_id.clone();
    let window = cx.add_window(|window, cx| {
        let mut options = RemoteEditorOptions::new("tab-1", EditorSource::Sftp(Some(conn)));
        options.paths = vec!["/app.js".into()];
        options.active_path = Some("/app.js".into());
        options.active = true;
        let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
        Scene {
            editor,
            elsewhere: cx.focus_handle(),
        }
    });
    let problems = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).problems())
            .unwrap()
    };
    wait_until(
        cx,
        Duration::from_secs(20),
        "the file to load and its syntax error to be found",
        |cx| problems(cx).is_some_and(|(counts, _)| counts == (1, 0)),
    );
    cx.simulate_keystrokes(window.into(), "f8");
    settle(cx, Duration::from_millis(20));
    // `')' expected.` marks the `;` that came instead (offset 21).
    assert_eq!(problems(cx).unwrap().1, Some((1, 21)));
    let cursor = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).cursor_offset(cx))
        .unwrap();
    assert_eq!(cursor, Some(21));
    cx.simulate_keystrokes(window.into(), "shift-f8");
    settle(cx, Duration::from_millis(20));
    assert_eq!(problems(cx).unwrap().1, Some((1, 21)));
    cx.simulate_keystrokes(window.into(), "escape");
    settle(cx, Duration::from_millis(20));
    assert_eq!(problems(cx).unwrap().1, None);
}

/// A window with the workspace on `paths`, the first of them in front, and what it asked of
/// the tab around it.
fn open_files(
    fx: &Fixture,
    paths: &[&str],
    configure: impl FnOnce(&mut RemoteEditorOptions) + 'static,
    cx: &mut TestAppContext,
) -> (WindowHandle<Scene>, Rc<RefCell<Vec<RemoteEditorEvent>>>) {
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let conn = fx.conn_id.clone();
    let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    let window = cx.add_window(move |window, cx| {
        let mut options = RemoteEditorOptions::new("tab-1", EditorSource::Sftp(Some(conn)));
        options.active_path = paths.first().cloned();
        options.paths = paths;
        options.active = true;
        configure(&mut options);
        let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
        cx.subscribe(&editor, move |_, _, event: &RemoteEditorEvent, _| {
            log.borrow_mut().push(event.clone())
        })
        .detach();
        Scene {
            editor,
            elsewhere: cx.focus_handle(),
        }
    });
    (window, events)
}

fn front_text(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<String> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).front_text(cx))
        .unwrap()
}

fn cursor(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<usize> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).cursor_offset(cx))
        .unwrap()
}

fn question(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<String> {
    window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).question().map(str::to_owned)
        })
        .unwrap()
}

fn open_paths(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Vec<String> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).paths().to_vec())
        .unwrap()
}

/// A file link of the terminal names a line and a column: the cursor goes there once the
/// file is loaded, and again for the next link, once per link.
#[gpui::test]
fn a_file_opens_at_the_line_and_column_a_link_names(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "one\ntwo\nthree four\nfive\n").unwrap();
    });
    let (window, _) = open_files(
        &fx,
        &["/notes.txt"],
        |options| {
            options.position = Some(EditorPosition {
                line_number: 3,
                column: 7,
            })
        },
        cx,
    );
    wait_until(
        cx,
        Duration::from_secs(20),
        "the cursor to go to line 3, column 7",
        |cx| cursor(window, cx) == Some(14),
    );
    window
        .update(cx, |scene, _, cx| {
            scene.editor.update(cx, |editor, cx| {
                editor.reveal(
                    "/notes.txt",
                    EditorPosition {
                        line_number: 2,
                        column: 2,
                    },
                    cx,
                )
            })
        })
        .unwrap();
    wait_until(
        cx,
        Duration::from_secs(5),
        "the cursor to go to line 2, column 2",
        |cx| cursor(window, cx) == Some(5),
    );
    // A line past the end is the file's last one (`validatePosition`).
    window
        .update(cx, |scene, _, cx| {
            scene.editor.update(cx, |editor, cx| {
                editor.reveal(
                    "/notes.txt",
                    EditorPosition {
                        line_number: 400,
                        column: 1,
                    },
                    cx,
                )
            })
        })
        .unwrap();
    wait_until(
        cx,
        Duration::from_secs(5),
        "the cursor to go to the last line",
        |cx| cursor(window, cx).is_some_and(|offset| offset >= 19),
    );
}

/// A file that is only being looked at is kept once it is changed: the tab is told, and the
/// next file opened to look at no longer takes its place.
#[gpui::test]
fn a_file_that_is_only_looked_at_is_kept_once_it_is_changed(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    });
    let (window, events) = open_files(
        &fx,
        &["/notes.txt"],
        |options| options.preview_path = Some("/notes.txt".into()),
        cx,
    );
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).as_deref() == Some("keep me\n")
    });
    let looked_at = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| {
                scene.editor.read(cx).preview_path().map(str::to_owned)
            })
            .unwrap()
    };
    assert_eq!(looked_at(cx).as_deref(), Some("/notes.txt"));
    assert!(events.borrow().is_empty());
    cx.simulate_input(window.into(), "x");
    settle(cx, Duration::from_millis(20));
    assert_eq!(front_text(window, cx).as_deref(), Some("xkeep me\n"));
    assert_eq!(looked_at(cx), None);
    assert_eq!(
        *events.borrow(),
        [RemoteEditorEvent::Keep("/notes.txt".into())]
    );
}

/// Closing an edited file offers to save it: Escape keeps it open, Save writes it and then
/// closes it, and the registry names it as unsaved in between.
#[gpui::test]
fn closing_an_edited_file_offers_to_save_it(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    });
    let (window, events) = open_files(&fx, &["/notes.txt"], |_| {}, cx);
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).as_deref() == Some("keep me\n")
    });
    cx.simulate_input(window.into(), "x");
    settle(cx, Duration::from_millis(20));
    let window_key = window.window_id().as_u64();
    let unsaved = cx.update(|_| unsaved_files(Some(window_key)));
    assert_eq!(unsaved.len(), 1);
    assert_eq!(
        (
            unsaved[0].file.name.as_str(),
            unsaved[0].file.folder.as_str()
        ),
        ("notes.txt", "/")
    );
    assert!(unsaved[0].file.save.is_some());
    assert_eq!(
        cx.update(|_| remote_editor_tabs(Some(window_key))),
        ["tab-1"]
    );

    cx.simulate_keystrokes(window.into(), "ctrl-w");
    settle(cx, Duration::from_millis(20));
    assert_eq!(
        question(window, cx).as_deref(),
        Some("Save changes to notes.txt?")
    );
    // Escape: the file stays, with its edits.
    cx.simulate_keystrokes(window.into(), "escape");
    settle(cx, Duration::from_millis(20));
    assert_eq!(question(window, cx), None);
    assert_eq!(open_paths(window, cx), ["/notes.txt"]);
    assert_eq!(front_text(window, cx).as_deref(), Some("xkeep me\n"));

    cx.simulate_keystrokes(window.into(), "ctrl-w");
    settle(cx, Duration::from_millis(20));
    window
        .update(cx, |scene, window, cx| {
            scene.editor.update(cx, |editor, cx| {
                editor.answer_unsaved_file(Some(UnsavedFileChoice::Save), window, cx)
            })
        })
        .unwrap();
    wait_until(
        cx,
        Duration::from_secs(20),
        "the file to be saved and closed",
        |cx| open_paths(window, cx).is_empty(),
    );
    assert_eq!(
        std::fs::read_to_string(fx.remote.join("notes.txt")).unwrap(),
        "xkeep me\n"
    );
    assert_eq!(
        events.borrow().last(),
        Some(&RemoteEditorEvent::Close("/notes.txt".into()))
    );
    assert!(cx.update(|_| unsaved_files(Some(window_key))).is_empty());
}

/// **Discard changes** closes the file as it is on the server.
#[gpui::test]
fn discarding_closes_an_edited_file_without_writing_it(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    });
    let (window, _) = open_files(&fx, &["/notes.txt"], |_| {}, cx);
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).as_deref() == Some("keep me\n")
    });
    cx.simulate_input(window.into(), "x");
    settle(cx, Duration::from_millis(20));
    cx.simulate_keystrokes(window.into(), "ctrl-w");
    settle(cx, Duration::from_millis(20));
    window
        .update(cx, |scene, window, cx| {
            scene.editor.update(cx, |editor, cx| {
                editor.answer_unsaved_file(Some(UnsavedFileChoice::Discard), window, cx)
            })
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(5), "the file to close", |cx| {
        open_paths(window, cx).is_empty()
    });
    assert_eq!(
        std::fs::read_to_string(fx.remote.join("notes.txt")).unwrap(),
        "keep me\n"
    );
}

/// A comparison's view, as source control would register one.
struct Comparison;

impl Render for Comparison {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child("comparison")
    }
}

struct Comparisons {
    opened: Rc<RefCell<Vec<ForeignTabRequest>>>,
}

impl ForeignTabKind for Comparisons {
    fn claims(&self, path: &str, _: &EditorSource) -> bool {
        path.starts_with("diff:")
    }

    fn label(&self, _: &str) -> Option<ForeignTabLabel> {
        Some(ForeignTabLabel {
            name: "notes.txt (Working tree)".into(),
            tooltip: Some("notes.txt".into()),
            icon_name: "notes.txt".into(),
        })
    }

    fn open(&self, request: ForeignTabRequest, _: &mut Window, cx: &mut gpui::App) -> ForeignTab {
        self.opened.borrow_mut().push(request);
        ForeignTab {
            view: cx.new(|_| Comparison).into(),
            focus: None,
        }
    }
}

/// A tab that is not a file's text: its kind's view is mounted, no file is read for it, it
/// is never unsaved, it can open a file beside itself, and the close chord closes it.
#[gpui::test]
fn a_tab_of_another_feature_is_hosted_without_being_read_as_a_file(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let kind = Rc::new(Comparisons {
        opened: opened.clone(),
    });
    cx.update(|cx| register_foreign_tab_kind(kind, cx));
    let (window, events) = open_files(&fx, &["diff:1", "/notes.txt"], |_| {}, cx);
    settle(cx, Duration::from_millis(50));
    {
        let opened = opened.borrow();
        assert_eq!(opened.len(), 1);
        assert_eq!(
            (opened[0].path.as_str(), opened[0].tab_id.as_str()),
            ("diff:1", "tab-1")
        );
        assert!(opened[0].refused.is_none());
    }
    assert_eq!(front_text(window, cx), None);
    // **Open file** of a comparison.
    let host = opened.borrow()[0].host.clone();
    cx.update(|cx| host.open_file("/notes.txt", cx));
    assert_eq!(
        *events.borrow(),
        [RemoteEditorEvent::Open("/notes.txt".into())]
    );
    cx.simulate_keystrokes(window.into(), "ctrl-w");
    settle(cx, Duration::from_millis(50));
    assert_eq!(open_paths(window, cx), ["/notes.txt"]);
    assert_eq!(opened.borrow().len(), 1);
    wait_until(
        cx,
        Duration::from_secs(20),
        "the file beside it to load",
        |cx| front_text(window, cx).as_deref() == Some("keep me\n"),
    );
}

/// A Nokia SR OS config is mirrored to its language server: what srpls finds shows as
/// problems, the status bar says what it is checked against, a conversion replaces the text
/// and the SR Tree lists what the file configures. Another file is not sent anywhere.
#[gpui::test]
fn an_sr_config_is_checked_by_its_language_server(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        admin-state enabel\n    }\n}\n";
    const DOC: &str = "tab-1:/pe1.sros.cfg";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
        std::fs::write(root.join("notes.txt"), "configure this\n").unwrap();
    });
    let line = FakeLine::default();
    cx.update(|cx| {
        let store = line.store(cx);
        SrLanguageStore::set_global(store, cx);
    });
    let (window, _) = open_files(&fx, &["/pe1.sros.cfg", "/notes.txt"], |_| {}, cx);
    let summary = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| {
                scene.editor.update(cx, |editor, cx| editor.sr_summary(cx))
            })
            .unwrap()
    };
    wait_until(
        cx,
        Duration::from_secs(20),
        "the config to be sent to its language server",
        |_| !line.sent.borrow().is_empty(),
    );
    // The file, and at once the questions for the colors srpls knows, for the blocks that
    // fold and for the outline.
    assert_eq!(
        line.take_sent(),
        [
            SrLanguageClientMessage::Open {
                doc: DOC.into(),
                language: SrLanguageId::Sros,
                text: CONFIG.into(),
            },
            SrLanguageClientMessage::Call {
                id: 1,
                call: SrLanguageCall::SemanticTokens { doc: DOC.into() },
            },
            SrLanguageClientMessage::Call {
                id: 2,
                call: SrLanguageCall::Folding { doc: DOC.into() },
            },
            SrLanguageClientMessage::Call {
                id: 3,
                call: SrLanguageCall::Symbols { doc: DOC.into() },
            }
        ]
    );
    assert_eq!(summary(cx).as_deref(), Some("SR OS"));

    let tell = |value: serde_json::Value| {
        line.tell(serde_json::from_value::<SrLanguageServerMessage>(value).unwrap())
    };
    tell(serde_json::json!({
        "op": "server", "language": "sros",
        "state": {"status": "running", "serverVersion": "0.1.8"}
    }));
    tell(serde_json::json!({
        "op": "document", "doc": DOC,
        "state": {"format": "brace", "version": "25.10", "loadedVersion": "25.10", "modelsLoaded": true}
    }));
    tell(serde_json::json!({
        "op": "diagnostics", "doc": DOC,
        "diagnostics": [{
            "range": {"start": {"line": 2, "character": 20}, "end": {"line": 2, "character": 26}},
            "severity": 1,
            "message": "enabel is not one of: enable, disable"
        }]
    }));
    wait_until(
        cx,
        Duration::from_secs(5),
        "the problem srpls found to show",
        |cx| {
            window
                .update(cx, |scene, _, cx| scene.editor.read(cx).problems())
                .unwrap()
                .is_some_and(|(counts, _)| counts == (1, 0))
        },
    );
    assert_eq!(summary(cx).as_deref(), Some("SR OS 25.10"));

    // Braces to flat paths: the answer replaces the text.
    window
        .update(cx, |scene, window, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.sr_convert(window, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let (id, call) = line.last_call().expect("a conversion was asked for");
    assert_eq!(
        call,
        SrLanguageCall::Convert {
            doc: DOC.into(),
            cursor_line: 0
        }
    );
    const FLAT: &str = "/configure port 1/1/c1 admin-state enabel\n";
    tell(serde_json::json!({
        "op": "result", "id": id, "result": {"content": FLAT, "cursorLine": 0}
    }));
    wait_until(
        cx,
        Duration::from_secs(5),
        "the flat paths to replace the braces",
        |cx| front_text(window, cx).as_deref() == Some(FLAT),
    );

    // The SR Tree asks for what the file configures.
    window
        .update(cx, |scene, _, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.show_sr_tree(true, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let (id, call) = line.last_call().expect("the tree was asked for");
    assert_eq!(call, SrLanguageCall::Inventory { doc: DOC.into() });
    tell(serde_json::json!({
        "op": "result", "id": id,
        "result": [{"label": "Hardware", "line": -1, "children": [
            {"label": "1/1/c1", "kind": "port", "state": "up", "line": 0}
        ]}]
    }));
    wait_until(cx, Duration::from_secs(5), "the SR Tree to be read", |cx| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).sr_tree_rows())
            .unwrap()
            == Some(vec![(0, "Hardware".to_string()), (1, "1/1/c1".to_string())])
    });

    // The other file was never a config of this kind.
    assert!(line.sent.borrow().iter().all(|message| !matches!(
        message,
        SrLanguageClientMessage::Open { doc, .. } if doc != DOC
    )));
}

/// A window on one SR OS config that its language server has open: the stand-in for the
/// server's line, and what was sent to it so far is taken.
fn open_sr_config(fx: &Fixture, line: &FakeLine, cx: &mut TestAppContext) -> WindowHandle<Scene> {
    cx.update(|cx| {
        let store = line.store(cx);
        SrLanguageStore::set_global(store, cx);
    });
    let (window, _) = open_files(fx, &["/pe1.sros.cfg"], |_| {}, cx);
    wait_until(
        cx,
        Duration::from_secs(20),
        "the config to be sent to its language server",
        |_| !line.sent.borrow().is_empty(),
    );
    tell(
        line,
        serde_json::json!({
            "op": "server", "language": "sros",
            "state": {"status": "running", "serverVersion": "0.1.8"}
        }),
    );
    tell(
        line,
        serde_json::json!({
            "op": "document", "doc": SR_DOC,
            "state": {"format": "brace", "version": "25.10", "loadedVersion": "25.10",
                      "modelsLoaded": true}
        }),
    );
    cx.run_until_parked();
    window
}

const SR_DOC: &str = "tab-1:/pe1.sros.cfg";

fn tell(line: &FakeLine, value: serde_json::Value) {
    line.tell(serde_json::from_value::<SrLanguageServerMessage>(value).unwrap());
}

/// Rest the pointer on the character at `offset` of the file in front.
fn point_at(window: WindowHandle<Scene>, offset: usize, cx: &mut TestAppContext) {
    let bounds = window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).text_bounds(offset..offset + 1, cx)
        })
        .unwrap()
        .expect("the character is on screen");
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    visual.run_until_parked();
}

fn hover_lines(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<Vec<String>> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).hover_lines())
        .unwrap()
}

/// Let the clock of the test go on by `millis`.
fn pass(cx: &mut TestAppContext, millis: u64) {
    cx.executor().advance_clock(Duration::from_millis(millis));
    cx.run_until_parked();
}

/// srpls grades what it finds four ways, and the editor keeps all four as Monaco does: an
/// error, a warning and an info are squiggled and stepped to with F8, a hint is three dots
/// under its first two columns that F8 passes over, and the hover tells each of them.
#[gpui::test]
fn problems_of_srpls_keep_their_severity_down_to_the_hint(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        admin-state enabel\n        mtu 9212\n        description \"to pe2\"\n        peer-as 65001\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    let found = |text: &str, severity: u8, message: &str| {
        let (row, content) = CONFIG
            .lines()
            .enumerate()
            .find(|(_, content)| content.contains(text))
            .unwrap();
        let start = content.find(text).unwrap();
        serde_json::json!({
            "range": {"start": {"line": row, "character": start},
                      "end": {"line": row, "character": start + text.len()}},
            "severity": severity, "message": message
        })
    };
    // Told out of order: the editor sorts them by how bad they are.
    tell(
        &line,
        serde_json::json!({"op": "diagnostics", "doc": SR_DOC, "diagnostics": [
            found("peer-as", 4, "a hint"),
            found("\"to pe2\"", 3, "an info"),
            found("9212", 2, "a warning"),
            found("enabel", 1, "an error"),
        ]}),
    );
    let problems = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).problems())
            .unwrap()
    };
    wait_until(cx, Duration::from_secs(5), "the problems to show", |cx| {
        // The status bar counts errors and warnings only.
        problems(cx).is_some_and(|(counts, _)| counts == (1, 1))
    });
    let at = |text: &str| CONFIG.find(text).unwrap();
    let marks = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).problem_marks())
        .unwrap();
    assert_eq!(
        marks,
        [
            (Severity::Error, at("enabel")..at("enabel") + 6),
            (Severity::Warning, at("9212")..at("9212") + 4),
            (Severity::Info, at("\"to pe2\"")..at("\"to pe2\"") + 8),
            // A hint marks two columns, whatever it is about.
            (Severity::Hint, at("peer-as")..at("peer-as") + 2),
        ]
    );

    // F8 goes from the worst on and comes round without the hint.
    for expected in [
        (1, at("enabel")),
        (2, at("9212")),
        (3, at("\"to pe2\"")),
        (1, at("enabel")),
    ] {
        cx.simulate_keystrokes(window.into(), "f8");
        cx.run_until_parked();
        assert_eq!(problems(cx).unwrap().1, Some(expected));
    }
    cx.simulate_keystrokes(window.into(), "escape");
    cx.run_until_parked();
    assert_eq!(problems(cx).unwrap().1, None);

    // The hover waits for the pointer to rest (250 ms), on a hint as on a problem.
    point_at(window, at("peer-as") + 1, cx);
    pass(cx, 200);
    assert_eq!(hover_lines(window, cx), None);
    pass(cx, 60);
    assert_eq!(hover_lines(window, cx), Some(vec!["a hint".to_string()]));
    // Past the hint's two columns there is nothing to tell: the hover stays for the time
    // the pointer would need to reach it (300 ms) and goes.
    point_at(window, at("peer-as") + 4, cx);
    pass(cx, 250);
    assert_eq!(hover_lines(window, cx), Some(vec!["a hint".to_string()]));
    pass(cx, 60);
    assert_eq!(hover_lines(window, cx), None);
    // A key takes a hover away at once.
    point_at(window, at("9212") + 2, cx);
    pass(cx, 260);
    assert_eq!(hover_lines(window, cx), Some(vec!["a warning".to_string()]));
    cx.simulate_keystrokes(window.into(), "right");
    cx.run_until_parked();
    assert_eq!(hover_lines(window, cx), None);
}

/// The answer to the newest call `wanted` picks, or a panic.
fn answer(line: &FakeLine, wanted: impl Fn(&SrLanguageCall) -> bool, result: serde_json::Value) {
    let id = line
        .sent
        .borrow()
        .iter()
        .rev()
        .find_map(|message| match message {
            SrLanguageClientMessage::Call { id, call } if wanted(call) => Some(*id),
            _ => None,
        })
        .expect("the call was sent");
    tell(
        line,
        serde_json::json!({"op": "result", "id": id, "result": result}),
    );
}

fn is_folding(call: &SrLanguageCall) -> bool {
    matches!(call, SrLanguageCall::Folding { .. })
}

/// An SR config folds by the blocks srpls names and by nothing else: there is no fold
/// before the answer, a block hides its lines down to its closing brace (Monaco hides a
/// region's last line), the blocks keep their lines through an edit, and the server is
/// asked again 200 ms after it.
#[gpui::test]
fn an_sr_config_folds_by_the_blocks_srpls_names(cx: &mut TestAppContext) {
    const CONFIG: &str = "# TiMOS\nconfigure {\n    port 1/1/c1 {\n        admin-state enable\n        ethernet {\n            mode network\n        }\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    let folds = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).folds(cx))
            .unwrap()
    };
    let hidden = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).hidden_lines(cx))
            .unwrap()
    };
    // The indentation folds nothing here: srpls is the one that says.
    assert_eq!(folds(cx), Vec::<(usize, usize)>::new());
    answer(
        &line,
        is_folding,
        serde_json::json!([
            {"startLine": 1, "endLine": 8},
            {"startLine": 2, "endLine": 7},
            {"startLine": 4, "endLine": 6},
            // Not blocks: one line, and one past the end of the text.
            {"startLine": 3, "endLine": 3},
            {"startLine": 5, "endLine": 40}
        ]),
    );
    cx.run_until_parked();
    assert_eq!(folds(cx), [(1, 8), (2, 7), (4, 6)]);

    window
        .update(cx, |scene, _, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.set_folded(2, true, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(hidden(cx), [3, 4, 5, 6, 7]);
    window
        .update(cx, |scene, _, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.set_folded(2, false, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(hidden(cx), Vec::<usize>::new());

    // A line typed above: the blocks are a line further down at once, before srpls is
    // asked.
    line.take_sent();
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    assert_eq!(front_text(window, cx).unwrap(), format!("\n{CONFIG}"));
    assert_eq!(folds(cx), [(2, 9), (3, 8), (5, 7)]);
    assert!(!line.take_sent().iter().any(
        |message| matches!(message, SrLanguageClientMessage::Call { call, .. } if is_folding(call))
    ));
    pass(cx, 200);
    assert!(line.sent.borrow().iter().any(
        |message| matches!(message, SrLanguageClientMessage::Call { call, .. } if is_folding(call))
    ));
    // Its answer is what counts from then on.
    answer(
        &line,
        is_folding,
        serde_json::json!([{"startLine": 2, "endLine": 9}]),
    );
    cx.run_until_parked();
    assert_eq!(folds(cx), [(2, 9)]);
}

/// A plain text file folds by its indentation as Monaco folds it: a block hides its last
/// line and the blank lines after it.
#[gpui::test]
fn a_text_file_folds_by_its_indentation(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "a\n  b\n  c\n\nd\n  e\n").unwrap();
    });
    let (window, _) = open_files(&fx, &["/notes.txt"], |_| {}, cx);
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).is_some_and(|text| !text.is_empty())
    });
    cx.run_until_parked();
    let folds = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).folds(cx))
        .unwrap();
    assert_eq!(folds, [(0, 3), (4, 6)]);
    window
        .update(cx, |scene, _, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.set_folded(0, true, cx))
        })
        .unwrap();
    cx.run_until_parked();
    let hidden = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).hidden_lines(cx))
        .unwrap();
    assert_eq!(hidden, [1, 2, 3]);
}

fn is_symbols(call: &SrLanguageCall) -> bool {
    matches!(call, SrLanguageCall::Symbols { .. })
}

/// Turn the wheel over the text of the file in front: `down` pixels further into the file.
fn wheel(window: WindowHandle<Scene>, down: f32, cx: &mut TestAppContext) {
    let over = window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).text_bounds(0..1, cx)
        })
        .unwrap()
        .map_or(point(px(300.), px(300.)), |bounds| {
            bounds.center() + point(px(200.), px(100.))
        });
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_event(ScrollEvent {
        position: over,
        delta: ScrollDelta::Pixels(point(px(0.), px(-down))),
        ..Default::default()
    });
    visual.run_until_parked();
}

/// Give the window a size in which the editor shows some twenty lines.
fn small_window(window: WindowHandle<Scene>, cx: &mut TestAppContext) {
    let visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(900.), px(520.)));
    cx.run_until_parked();
}

fn sticky_lines(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Vec<usize> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).sticky_lines(cx))
        .unwrap()
}

/// Sticky scroll goes by the outline srpls gives: the lines that open the blocks around the
/// top of the view stay there while their block is scrolled through, a block's end pushes
/// its line out, and a click on one goes to it.
#[gpui::test]
fn the_blocks_around_the_top_of_an_sr_config_stick(cx: &mut TestAppContext) {
    // configure { router "Base" { interface "a" { 40 leaves } interface "b" { 40 leaves } } }
    let leaves = |name: &str| -> String {
        (0..40)
            .map(|leaf| format!("            {name}-{leaf} enable\n"))
            .collect()
    };
    let config = format!(
        "configure {{\n    router \"Base\" {{\n        interface \"a\" {{\n{}        }}\n        interface \"b\" {{\n{}        }}\n    }}\n}}\n",
        leaves("a"),
        leaves("b")
    );
    let text = config.clone();
    let fx = Fixture::start(move |root| {
        std::fs::write(root.join("pe1.sros.cfg"), &text).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    small_window(window, cx);
    // Lines from zero: 0 configure, 1 router, 2 interface a, 3..=42 leaves, 43 its brace,
    // 44 interface b, 45..=84 leaves, 85 its brace, 86 and 87 the last two braces.
    let block = |name: &str, lines: (usize, usize), column: usize, children: serde_json::Value| {
        serde_json::json!({
            "name": name, "kind": 23,
            "range": {"start": {"line": lines.0, "character": 0},
                      "end": {"line": lines.1, "character": 0}},
            "selectionRange": {"start": {"line": lines.0, "character": column},
                               "end": {"line": lines.0, "character": column + name.len()}},
            "children": children
        })
    };
    answer(
        &line,
        is_symbols,
        serde_json::json!([block(
            "configure",
            (0, 87),
            0,
            serde_json::json!([block(
                "router \"Base\"",
                (1, 86),
                4,
                serde_json::json!([
                    block("interface \"a\"", (2, 43), 8, serde_json::json!([])),
                    block("interface \"b\"", (44, 85), 8, serde_json::json!([])),
                ])
            )])
        )]),
    );
    cx.run_until_parked();
    let outline = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).outline())
        .unwrap();
    assert_eq!(
        outline,
        [
            (0, "configure".to_string()),
            (1, "router \"Base\"".to_string()),
            (2, "interface \"a\"".to_string()),
            (2, "interface \"b\"".to_string()),
        ]
    );

    // At the top of the file nothing sticks.
    assert_eq!(sticky_lines(window, cx), Vec::<usize>::new());
    // Lines are 18 high under 11 of padding: 200 down, the first three are out of sight and
    // open the blocks around what is shown.
    wheel(window, 200., cx);
    assert_eq!(sticky_lines(window, cx), [1, 2, 3]);
    // Into the second interface: its line takes the place of the first's.
    wheel(window, 700., cx);
    assert_eq!(sticky_lines(window, cx), [1, 2, 45]);

    // Shift and a click go to where the line's block ends: the second interface's brace.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let bounds = visual
        .debug_bounds("sticky-scroll-line-2")
        .expect("the third sticky line is drawn");
    visual.simulate_click(
        bounds.origin + point(px(60.), px(9.)),
        Modifiers {
            shift: true,
            ..Modifiers::none()
        },
    );
    visual.run_until_parked();
    let brace: usize = config.split_inclusive('\n').take(85).map(str::len).sum();
    assert_eq!(cursor(window, cx), Some(brace));
    assert_eq!(sticky_lines(window, cx), [1, 2, 45]);

    // A click on the router's line goes to it: the cursor is on its name, and it is back in
    // sight, so nothing has to stick.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let bounds = visual
        .debug_bounds("sticky-scroll-line-1")
        .expect("the second sticky line is drawn");
    visual.simulate_click(bounds.origin + point(px(60.), px(9.)), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(cursor(window, cx), Some(config.find("router").unwrap()));
    assert_eq!(sticky_lines(window, cx), Vec::<usize>::new());
}

/// Without an outline the blocks are what folds: a text file's indentation.
#[gpui::test]
fn the_indented_blocks_of_a_text_file_stick(cx: &mut TestAppContext) {
    let text: String = std::iter::once("servers:\n".to_string())
        .chain(std::iter::once("  web:\n".to_string()))
        .chain((0..60).map(|line| format!("    option-{line}: yes\n")))
        .chain(std::iter::once("done\n".to_string()))
        // Enough below the block to scroll while it is folded.
        .chain((0..60).map(|line| format!("tail-{line}\n")))
        .collect();
    let fx = Fixture::start(move |root| {
        std::fs::write(root.join("notes.txt"), &text).unwrap();
    });
    let (window, _) = open_files(&fx, &["/notes.txt"], |_| {}, cx);
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).is_some_and(|text| !text.is_empty())
    });
    cx.run_until_parked();
    small_window(window, cx);
    assert_eq!(sticky_lines(window, cx), Vec::<usize>::new());
    wheel(window, 300., cx);
    assert_eq!(sticky_lines(window, cx), [1, 2]);

    // The chevron beside a sticky line, shown while the pointer is over the numbers, folds
    // the line's block and leaves the line where it stuck.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let numbers = visual
        .debug_bounds("sticky-scroll-line-1")
        .expect("the second sticky line is drawn");
    visual.simulate_mouse_move(
        numbers.origin - point(px(30.), px(-9.)),
        None,
        Modifiers::none(),
    );
    visual.run_until_parked();
    let chevron = visual
        .debug_bounds("sticky-scroll-fold-1")
        .expect("the second sticky line has a chevron");
    visual.simulate_click(chevron.center(), Modifiers::none());
    visual.run_until_parked();
    let folds = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).hidden_lines(cx))
        .unwrap();
    assert_eq!(folds, (2..62).collect::<Vec<usize>>());
    assert_eq!(sticky_lines(window, cx), [1, 2]);
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let chevron = visual
        .debug_bounds("sticky-scroll-fold-1")
        .expect("the folded sticky line keeps its chevron");
    visual.simulate_click(chevron.center(), Modifiers::none());
    visual.run_until_parked();
    let folds = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).hidden_lines(cx))
        .unwrap();
    assert_eq!(folds, Vec::<usize>::new());

    // A folded block is one line: it sticks while that line leaves the view, and no longer.
    window
        .update(cx, |scene, _, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.set_folded(0, true, cx))
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(sticky_lines(window, cx), [1]);
    wheel(window, 18., cx);
    assert_eq!(sticky_lines(window, cx), Vec::<usize>::new());
}

/// The rows of Go to Symbol: each symbol's name, and a star before the one the keys are on.
fn symbol_rows(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<Vec<String>> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).goto_symbol_rows())
        .unwrap()
        .map(|rows| {
            rows.into_iter()
                .map(|(name, container, active)| {
                    let star = if active { "*" } else { "" };
                    if container.is_empty() {
                        format!("{star}{name}")
                    } else {
                        format!("{star}{name} in {container}")
                    }
                })
                .collect()
        })
}

fn quick_input(
    window: WindowHandle<Scene>,
    cx: &mut TestAppContext,
) -> Option<(&'static str, String)> {
    window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).quick_input_value(cx)
        })
        .unwrap()
}

fn scroll_top(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> f32 {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).scroll_top(cx))
        .unwrap()
}

/// Go to Symbol (Ctrl+Shift+O) lists the outline srpls gives, starts on the symbol the
/// cursor is in, narrows to what is typed with the best match first, shows the symbol the
/// keys are on, and goes to the one that is picked; with a colon in the place of the "@"
/// the quick input is Go to Line.
#[gpui::test]
fn go_to_symbol_lists_the_outline_and_goes_to_what_is_picked(cx: &mut TestAppContext) {
    // Lines from zero: 0 configure, 1 port, 2 its admin-state, 3 its brace, 4 router,
    // 5 autonomous-system, 6 interface, 7..=66 its leaves, 67 its admin-state, 68 its brace,
    // 69 and 70 the last two braces.
    let leaves: String = (0..60)
        .map(|leaf| format!("            leaf-{leaf} enable\n"))
        .collect();
    let config = format!(
        "configure {{\n    port 1/1/c1 {{\n        admin-state enable\n    }}\n    router \"Base\" {{\n        autonomous-system 65001\n        interface \"system\" {{\n{leaves}            admin-state enable\n        }}\n    }}\n}}\n"
    );
    let text = config.clone();
    let fx = Fixture::start(move |root| {
        std::fs::write(root.join("pe1.sros.cfg"), &text).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    small_window(window, cx);
    let symbol = |name: &str,
                  kind: u8,
                  lines: (usize, usize),
                  column: usize,
                  children: serde_json::Value| {
        serde_json::json!({
            "name": name, "kind": kind,
            "range": {"start": {"line": lines.0, "character": 0},
                      "end": {"line": lines.1,
                              "character": if lines.0 == lines.1 { 40 } else { 0 }}},
            "selectionRange": {"start": {"line": lines.0, "character": column},
                               "end": {"line": lines.0, "character": column + name.len()}},
            "children": children
        })
    };
    let none = || serde_json::json!([]);
    answer(
        &line,
        is_symbols,
        serde_json::json!([symbol(
            "configure",
            23,
            (0, 70),
            0,
            serde_json::json!([
                symbol(
                    "port 1/1/c1",
                    23,
                    (1, 3),
                    4,
                    serde_json::json!([symbol("admin-state", 7, (2, 2), 8, none())])
                ),
                symbol(
                    "router \"Base\"",
                    23,
                    (4, 69),
                    4,
                    serde_json::json!([
                        symbol("autonomous-system", 7, (5, 5), 8, none()),
                        symbol(
                            "interface \"system\"",
                            23,
                            (6, 68),
                            8,
                            serde_json::json!([symbol("admin-state", 7, (67, 67), 12, none())])
                        ),
                    ])
                ),
            ])
        )]),
    );
    cx.run_until_parked();

    // The cursor on the autonomous system's line: the list starts on that symbol.
    let on_as = config.find("autonomous-system").unwrap();
    let bounds = window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).text_bounds(on_as..on_as + 1, cx)
        })
        .unwrap()
        .expect("the line is on screen");
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_click(bounds.origin + point(px(1.), px(9.)), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(cursor(window, cx), Some(on_as));
    cx.simulate_keystrokes(window.into(), "ctrl-shift-o");
    cx.run_until_parked();
    assert_eq!(quick_input(window, cx), Some(("symbol", "@".to_string())));
    let rows = |rows: &[&str]| Some(rows.iter().map(|row| row.to_string()).collect::<Vec<_>>());
    assert_eq!(
        symbol_rows(window, cx),
        rows(&[
            "configure",
            "port 1/1/c1 in configure",
            "admin-state in port 1/1/c1",
            "router \"Base\" in configure",
            "*autonomous-system in router \"Base\"",
            "interface \"system\" in router \"Base\"",
            "admin-state in interface \"system\"",
        ])
    );

    // What is typed narrows the list, which starts on its first row; the arrows go around.
    cx.simulate_input(window.into(), "adm");
    cx.run_until_parked();
    assert_eq!(
        symbol_rows(window, cx),
        rows(&[
            "*admin-state in port 1/1/c1",
            "admin-state in interface \"system\""
        ])
    );
    assert_eq!(scroll_top(window, cx), 0.);
    cx.simulate_keystrokes(window.into(), "up");
    cx.run_until_parked();
    assert_eq!(
        symbol_rows(window, cx),
        rows(&[
            "admin-state in port 1/1/c1",
            "*admin-state in interface \"system\""
        ])
    );
    // The symbol the keys are on is shown: line 67 is far down the file.
    let shown = scroll_top(window, cx);
    assert!(shown > 500., "{shown}");

    // Escape puts the view back and the list away.
    cx.simulate_keystrokes(window.into(), "escape");
    cx.run_until_parked();
    assert_eq!(symbol_rows(window, cx), None);
    assert_eq!(scroll_top(window, cx), 0.);
    assert_eq!(cursor(window, cx), Some(on_as));

    // With a colon the quick input is Go to Line, and with an "@" again Go to Symbol.
    cx.simulate_keystrokes(window.into(), "ctrl-shift-o");
    cx.simulate_keystrokes(window.into(), "ctrl-a");
    cx.simulate_input(window.into(), ":3");
    cx.run_until_parked();
    assert_eq!(quick_input(window, cx), Some(("line", ":3".to_string())));
    assert_eq!(symbol_rows(window, cx), None);
    cx.simulate_keystrokes(window.into(), "ctrl-a");
    cx.simulate_input(window.into(), "@sys base");
    cx.run_until_parked();
    assert_eq!(
        quick_input(window, cx),
        Some(("symbol", "@sys base".to_string()))
    );
    // The first word is for the symbol and the second for what holds it.
    assert_eq!(
        symbol_rows(window, cx),
        rows(&[
            "*autonomous-system in router \"Base\"",
            "interface \"system\" in router \"Base\""
        ])
    );

    // After a colon the symbols are grouped by their kind.
    cx.simulate_keystrokes(window.into(), "ctrl-a");
    cx.simulate_input(window.into(), "@:");
    cx.run_until_parked();
    assert_eq!(
        symbol_rows(window, cx),
        rows(&[
            "*admin-state in port 1/1/c1",
            "autonomous-system in router \"Base\"",
            "admin-state in interface \"system\"",
            "configure",
            "port 1/1/c1 in configure",
            "router \"Base\" in configure",
            "interface \"system\" in router \"Base\"",
        ])
    );

    // Enter goes to the symbol the keys are on: the start of its name.
    cx.simulate_keystrokes(window.into(), "down down enter");
    cx.run_until_parked();
    assert_eq!(symbol_rows(window, cx), None);
    assert_eq!(
        cursor(window, cx),
        Some(config.rfind("admin-state").unwrap())
    );

    // A click on a row goes to its symbol as well.
    cx.simulate_keystrokes(window.into(), "ctrl-shift-o");
    cx.run_until_parked();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let row = visual
        .debug_bounds("goto-symbol-row-1")
        .expect("the second row is drawn");
    visual.simulate_click(row.center(), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(symbol_rows(window, cx), None);
    assert_eq!(cursor(window, cx), Some(config.find("port").unwrap()));
}

/// A file without an outline to go by has no Go to Symbol: the keys do nothing there.
#[gpui::test]
fn go_to_symbol_is_for_files_with_an_outline(cx: &mut TestAppContext) {
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("notes.txt"), "one\ntwo\n").unwrap();
    });
    let (window, _) = open_files(&fx, &["/notes.txt"], |_| {}, cx);
    wait_until(cx, Duration::from_secs(20), "the file to load", |cx| {
        front_text(window, cx).is_some_and(|text| !text.is_empty())
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(window.into(), "ctrl-shift-o");
    cx.run_until_parked();
    assert_eq!(quick_input(window, cx), None);
    // Go to Line stays Go to Line there, whatever is typed.
    cx.simulate_keystrokes(window.into(), "ctrl-g");
    cx.simulate_keystrokes(window.into(), "ctrl-a");
    cx.simulate_input(window.into(), "@");
    cx.run_until_parked();
    assert_eq!(quick_input(window, cx), Some(("line", "@".to_string())));
}

fn goto_state(
    window: WindowHandle<Scene>,
    cx: &mut TestAppContext,
) -> Option<(Vec<String>, Option<String>)> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).sr_goto_state(cx))
        .unwrap()
}

/// Go to path lists the paths of the config under its field as soon as it opens: what is
/// typed narrows them, Enter goes to the one that is highlighted, and text the list has
/// nothing for is asked of srpls once.
#[gpui::test]
fn go_to_path_offers_the_paths_of_the_config_under_its_field(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        admin-state enable\n    }\n    router \"Base\" {\n        autonomous-system 65001\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    let open = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, window, cx| {
                scene
                    .editor
                    .update(cx, |editor, cx| editor.open_sr_goto_path(window, cx))
            })
            .unwrap();
        cx.run_until_parked();
    };
    let paths = serde_json::json!([
        {"line": 0, "path": "/configure"},
        {"line": 1, "path": "/configure port 1/1/c1"},
        {"line": 2, "path": "/configure port 1/1/c1 admin-state"},
        {"line": 4, "path": "/configure router \"Base\""},
        {"line": 5, "path": "/configure router \"Base\" autonomous-system"},
        // A path is listed once, at its first line.
        {"line": 7, "path": "/configure"},
    ]);
    let is_paths = |call: &SrLanguageCall| matches!(call, SrLanguageCall::DocumentPaths { .. });
    let is_goto = |call: &SrLanguageCall| matches!(call, SrLanguageCall::GotoPath { .. });
    let named = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };

    open(cx);
    assert_eq!(goto_state(window, cx), Some((Vec::new(), None)));
    answer(&line, is_paths, paths.clone());
    cx.run_until_parked();
    assert_eq!(
        goto_state(window, cx).map(|(paths, _)| paths.len()),
        Some(5)
    );
    // What is typed narrows the list, whatever its case; Enter goes to its first path.
    cx.simulate_input(window.into(), "ROUT");
    cx.run_until_parked();
    assert_eq!(
        goto_state(window, cx),
        Some((
            named(&[
                "/configure router \"Base\"",
                "/configure router \"Base\" autonomous-system"
            ]),
            None
        ))
    );
    cx.simulate_keystrokes(window.into(), "down enter");
    cx.run_until_parked();
    assert_eq!(goto_state(window, cx), None);
    assert_eq!(
        cursor(window, cx),
        Some(CONFIG.find("autonomous-system").unwrap())
    );

    // Text the list has nothing for goes to srpls, which finds the nearest part or none.
    open(cx);
    answer(&line, is_paths, paths.clone());
    cx.simulate_input(window.into(), "/configure system");
    cx.run_until_parked();
    assert_eq!(goto_state(window, cx), Some((Vec::new(), None)));
    line.sent.borrow_mut().clear();
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    answer(
        &line,
        is_goto,
        serde_json::json!({"line": -1, "exact": false}),
    );
    cx.run_until_parked();
    assert_eq!(
        goto_state(window, cx),
        Some((Vec::new(), Some("No such path in this file.".to_string())))
    );
    // Enter takes the same text once.
    let asked = line.sent.borrow().len();
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    assert_eq!(line.sent.borrow().len(), asked);
    // Typing takes the complaint away, and other text is asked again.
    cx.simulate_input(window.into(), " name");
    cx.run_until_parked();
    assert_eq!(goto_state(window, cx), Some((Vec::new(), None)));
    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    answer(
        &line,
        is_goto,
        serde_json::json!({"line": 1, "exact": false}),
    );
    cx.run_until_parked();
    assert_eq!(goto_state(window, cx), None);
    assert_eq!(cursor(window, cx), Some(CONFIG.find("port").unwrap()));
}

fn is_completion(call: &SrLanguageCall) -> bool {
    matches!(call, SrLanguageCall::Completion { .. })
}

/// Where srpls was asked for suggestions since the last look: line and byte of the line.
fn asked(line: &FakeLine) -> Vec<(u32, u32)> {
    line.sent
        .borrow()
        .iter()
        .filter_map(|message| match message {
            SrLanguageClientMessage::Call {
                call: SrLanguageCall::Completion { position, .. },
                ..
            } => Some((position.line, position.character)),
            _ => None,
        })
        .collect()
}

fn suggest_rows(
    window: WindowHandle<Scene>,
    cx: &mut TestAppContext,
) -> Option<(Vec<String>, usize)> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).suggest_rows())
        .unwrap()
}

fn suggest_view(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> SuggestView {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).suggest_view())
        .unwrap()
}

fn place_cursor(window: WindowHandle<Scene>, offset: usize, cx: &mut TestAppContext) {
    window
        .update(cx, |scene, window, cx| {
            scene
                .editor
                .update(cx, |editor, cx| editor.place_cursor(offset, window, cx))
        })
        .unwrap();
    cx.run_until_parked();
}

/// What srpls offers in a port: leaves by their name and a blank, a block as a snippet in
/// braces that carries the line's indentation, each over the bytes from `start` to `end`.
fn port_suggestions(row: u32, start: u32, end: u32) -> serde_json::Value {
    let range = serde_json::json!({"start": {"line": row, "character": start},
                                   "end": {"line": row, "character": end}});
    let leaf = |name: &str, detail: &str| {
        serde_json::json!({"label": name, "kind": 10, "detail": detail,
            "textEdit": {"range": range, "newText": format!("{name} ")}})
    };
    let block = |name: &str| {
        serde_json::json!({"label": name, "kind": 9, "insertTextFormat": 2,
            "detail": format!("Enter the {name} context"),
            "textEdit": {"range": range,
                         "newText": format!("{name} {{\n        \t$0\n        }}")}})
    };
    serde_json::json!([
        leaf("description", "Text description"),
        block("ethernet"),
        block("access"),
        leaf("apply-groups", "Apply a configuration group at this level"),
        leaf("admin-state", "Administrative state of the port"),
        block("connector"),
    ])
}

/// Suggestions come as Monaco lists them. Enter in a block asks srpls by hand, what is
/// typed narrows and ranks the answer without asking again, the arrow keys walk the rows
/// round the ends, Enter and Tab put a row in over what was typed of it, a space after a
/// leaf and a word begun ask by themselves, and Escape and a click close the list.
#[gpui::test]
fn suggestions_are_listed_narrowed_and_put_in_as_monaco_does(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        admin-state enable\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    line.take_sent();
    let named = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let key = |cx: &mut TestAppContext, keys: &str| {
        cx.simulate_keystrokes(window.into(), keys);
        cx.run_until_parked();
    };
    let typed = |cx: &mut TestAppContext, text: &str| {
        cx.simulate_input(window.into(), text);
        cx.run_until_parked();
    };

    // Enter at the end of a line of the port: the next keyword is asked for by hand.
    place_cursor(window, CONFIG.find("enable").unwrap() + 6, cx);
    assert_eq!(asked(&line), []);
    key(cx, "enter");
    let before = "configure {\n    port 1/1/c1 {\n        admin-state enable\n        ";
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!("{before}\n    }}\n}}\n"))
    );
    assert_eq!(asked(&line), [(3, 8)]);
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    // An answer that takes its time says so.
    pass(cx, 60);
    assert_eq!(suggest_view(window, cx), SuggestView::Loading);
    answer(&line, is_completion, port_suggestions(3, 8, 8));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Open);
    // By name, but a word the block holds already comes first (Monaco's locality bonus);
    // the first row is under the keys.
    let all = named(&[
        "admin-state",
        "access",
        "apply-groups",
        "connector",
        "description",
        "ethernet",
    ]);
    assert_eq!(suggest_rows(window, cx), Some((all.clone(), 0)));
    // Ctrl+Space shows more of the row the keys are on beside the list, row after row,
    // until it is pressed again.
    let told = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| scene.editor.read(cx).suggest_told())
            .unwrap()
    };
    assert_eq!(told(cx), None);
    key(cx, "ctrl-space");
    assert_eq!(
        told(cx),
        Some((Some("Administrative state of the port".to_string()), None))
    );
    key(cx, "down");
    assert_eq!(
        told(cx),
        Some((Some("Enter the access context".to_string()), None))
    );
    key(cx, "up ctrl-space");
    assert_eq!(told(cx), None);
    assert_eq!(suggest_rows(window, cx), Some((all.clone(), 0)));

    // What is typed narrows the list: only a word that starts with it is left, and srpls
    // is not asked again.
    line.take_sent();
    typed(cx, "a");
    // (Rows that fit equally well stay in the order they had.)
    let with_a = named(&["admin-state", "access", "apply-groups"]);
    assert_eq!(suggest_rows(window, cx), Some((with_a.clone(), 0)));
    key(cx, "down");
    assert_eq!(suggest_rows(window, cx), Some((with_a.clone(), 1)));
    key(cx, "down down");
    assert_eq!(suggest_rows(window, cx), Some((with_a.clone(), 0)));
    key(cx, "up");
    assert_eq!(suggest_rows(window, cx), Some((with_a.clone(), 2)));
    // The cursor stayed on its line: the arrows were the list's.
    assert_eq!(cursor(window, cx), Some(before.len() + 1));
    typed(cx, "g");
    assert_eq!(
        suggest_rows(window, cx),
        Some((named(&["apply-groups"]), 0))
    );
    // Backspace widens it again from what srpls gave, in the order of that.
    key(cx, "backspace");
    let again = named(&["access", "admin-state", "apply-groups"]);
    assert_eq!(suggest_rows(window, cx), Some((again, 0)));
    typed(cx, "d");
    assert_eq!(suggest_rows(window, cx), Some((named(&["admin-state"]), 0)));
    assert_eq!(asked(&line), []);
    // Enter puts the row in over what was typed of it.
    key(cx, "enter");
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!("{before}admin-state \n    }}\n}}\n"))
    );
    assert_eq!(cursor(window, cx), Some(before.len() + 12));
    assert_eq!(asked(&line), []);

    // A word begun asks by itself, a moment after the key.
    typed(cx, "e");
    assert_eq!(asked(&line), []);
    pass(cx, 15);
    assert_eq!(asked(&line), [(3, 21)]);
    let values = |end: u32| {
        let range = serde_json::json!({"start": {"line": 3, "character": 20},
                                       "end": {"line": 3, "character": end}});
        serde_json::json!([
            {"label": "enable", "kind": 20, "textEdit": {"range": range, "newText": "enable"}},
            {"label": "disable", "kind": 20, "textEdit": {"range": range, "newText": "disable"}},
        ])
    };
    answer(&line, is_completion, values(21));
    cx.run_until_parked();
    // Asked for by typing, nothing says "Loading..."; "e" starts one of the two words.
    assert_eq!(suggest_rows(window, cx), Some((named(&["enable"]), 0)));
    // Tab puts it in as well.
    key(cx, "tab");
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!("{before}admin-state enable\n    }}\n}}\n"))
    );
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);

    // A row that is typed out already is not Enter's: Enter breaks the line.
    key(cx, "backspace");
    line.take_sent();
    typed(cx, "e");
    pass(cx, 15);
    answer(&line, is_completion, values(26));
    cx.run_until_parked();
    assert_eq!(suggest_rows(window, cx), Some((named(&["enable"]), 0)));
    key(cx, "enter");
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!(
            "{before}admin-state enable\n        \n    }}\n}}\n"
        ))
    );
    // On the new line the list is asked for again; Escape closes it.
    assert_eq!(asked(&line).last(), Some(&(4, 8)));
    answer(&line, is_completion, port_suggestions(4, 8, 8));
    cx.run_until_parked();
    assert_eq!(suggest_rows(window, cx), Some((all.clone(), 0)));
    key(cx, "escape");
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);

    // A space is a trigger character; an answer of nothing shows nothing when the list
    // came by typing, and "No suggestions." when it was asked for by hand.
    line.take_sent();
    typed(cx, "x");
    pass(cx, 15);
    answer(&line, is_completion, serde_json::json!([]));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    line.take_sent();
    typed(cx, " ");
    assert_eq!(asked(&line), [(4, 10)]);
    answer(&line, is_completion, serde_json::json!([]));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    key(cx, "ctrl-space");
    answer(&line, is_completion, serde_json::Value::Null);
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Empty);
    key(cx, "escape");
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);

    // A click in the text closes a list, and so does the keyboard going elsewhere.
    key(cx, "ctrl-space");
    answer(&line, is_completion, port_suggestions(4, 10, 10));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Open);
    let at = window
        .update(cx, |scene, _, cx| {
            scene.editor.read(cx).text_bounds(0..1, cx)
        })
        .unwrap()
        .expect("the first character is on screen");
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_click(at.center(), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    // (A window tells of the keyboard only while it is the one in front.)
    let draw = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.run_until_parked();
    };
    cx.update_window(window.into(), |_, window, _| window.activate_window())
        .unwrap();
    draw(cx);
    key(cx, "ctrl-space");
    answer(&line, is_completion, port_suggestions(0, 0, 0));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Open);
    window
        .update(cx, |scene, window, cx| scene.elsewhere.focus(window, cx))
        .unwrap();
    // (The editor hears of it when the window is next drawn.)
    draw(cx);
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
}

fn snippet_stops(
    window: WindowHandle<Scene>,
    cx: &mut TestAppContext,
) -> Vec<(std::ops::Range<usize>, bool)> {
    let mut stops = window
        .update(cx, |scene, _, cx| scene.editor.read(cx).snippet_stops())
        .unwrap();
    stops.sort_by_key(|(range, _)| range.start);
    stops
}

/// A block of srpls goes in as the snippet it is, written as Monaco writes it, with the
/// cursor at its stop. A snippet with several stops is walked with Tab and Shift+Tab: a
/// stop that stands twice is typed in both places, a stop with a choice offers its options
/// in the list, and the snippet is left at its last stop or with Escape.
#[gpui::test]
fn a_block_goes_in_as_a_snippet_and_tab_walks_its_stops(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        admin-state enable\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    let named = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let key = |cx: &mut TestAppContext, keys: &str| {
        cx.simulate_keystrokes(window.into(), keys);
        cx.run_until_parked();
    };
    let typed = |cx: &mut TestAppContext, text: &str| {
        cx.simulate_input(window.into(), text);
        cx.run_until_parked();
    };
    let blanks = |count: usize| " ".repeat(count);

    place_cursor(window, CONFIG.find("enable").unwrap() + 6, cx);
    key(cx, "enter");
    answer(&line, is_completion, port_suggestions(3, 8, 8));
    cx.run_until_parked();
    typed(cx, "e");
    assert_eq!(suggest_rows(window, cx), Some((named(&["ethernet"]), 0)));
    key(cx, "enter");
    // srpls writes the line's indentation into its block and Monaco fits a snippet to the
    // line it goes into, so the inside of the block stands twice as deep: as upstream.
    let before = "configure {\n    port 1/1/c1 {\n        admin-state enable\n        ";
    let block = format!("ethernet {{\n{}", blanks(20));
    let after = format!("\n{}}}\n    }}\n}}\n", blanks(16));
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!("{before}{block}{after}"))
    );
    // The cursor is at the block's stop, which was its last: the snippet is done.
    assert_eq!(cursor(window, cx), Some(before.len() + block.len()));
    assert_eq!(snippet_stops(window, cx), []);
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);

    // A snippet with stops, asked for by hand inside the block.
    line.take_sent();
    key(cx, "ctrl-space");
    assert_eq!(asked(&line), [(4, 20)]);
    answer(
        &line,
        is_completion,
        serde_json::json!([{
            "label": "interface", "kind": 9, "insertTextFormat": 2,
            "textEdit": {
                "range": {"start": {"line": 4, "character": 20},
                          "end": {"line": 4, "character": 20}},
                "newText": "interface \"${1:name}\" {\n\tadmin-state ${2|enable,disable|}\n\tdescription \"to $1\"\n\t$0\n}"
            }
        }]),
    );
    cx.run_until_parked();
    assert_eq!(suggest_rows(window, cx), Some((named(&["interface"]), 0)));
    key(cx, "enter");
    let start = before.len() + block.len();
    let inside = blanks(24);
    let written = |name: &str, state: &str| {
        format!(
            "interface \"{name}\" {{\n{inside}admin-state {state}\n{inside}description \"to {name}\"\n{inside}\n{}}}",
            blanks(20)
        )
    };
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!(
            "{before}{block}{}{after}",
            written("name", "enable")
        ))
    );
    // The first stop is selected where it stands, and every stop is marked: the name
    // twice, the choice, and the last stop as a frame.
    let name = start + "interface \"".len();
    let state = start + format!("interface \"name\" {{\n{inside}admin-state ").len();
    let again = state + format!("enable\n{inside}description \"to ").len();
    let last = again + format!("name\"\n{inside}").len();
    assert_eq!(
        snippet_stops(window, cx),
        [
            (name..name + 4, false),
            (state..state + 6, false),
            (again..again + 4, false),
            (last..last, true),
        ]
    );
    // What is typed goes into both places of the stop, and the marks follow.
    typed(cx, "lo0");
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!(
            "{before}{block}{}{after}",
            written("lo0", "enable")
        ))
    );
    assert_eq!(snippet_stops(window, cx)[0], (name..name + 3, false));
    assert_eq!(snippet_stops(window, cx)[2], (again - 1..again + 2, false));

    // Tab goes to the choice: its first option is selected and the list offers them all.
    key(cx, "tab");
    assert_eq!(
        suggest_rows(window, cx),
        Some((named(&["enable", "disable"]), 0))
    );
    assert_eq!(cursor(window, cx), Some(state - 1 + 6));
    // Shift+Tab goes back to the name, Tab to the choice again.
    key(cx, "shift-tab");
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    assert_eq!(cursor(window, cx), Some(name + 3));
    key(cx, "tab");
    assert_eq!(
        suggest_rows(window, cx),
        Some((named(&["enable", "disable"]), 0))
    );
    // The option that is picked takes the place of the one that stood there, and the
    // cursor goes on to the last stop, which ends the snippet.
    key(cx, "down enter");
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some(&*format!(
            "{before}{block}{}{after}",
            written("lo0", "disable")
        ))
    );
    assert_eq!(cursor(window, cx), Some(last - 2 + 1));
    assert_eq!(snippet_stops(window, cx), []);
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);

    // Escape leaves a snippet where it is.
    key(cx, "ctrl-space");
    answer(
        &line,
        is_completion,
        serde_json::json!([{"label": "mtu", "insertTextFormat": 2, "insertText": "mtu ${1:9212} $0"}]),
    );
    cx.run_until_parked();
    key(cx, "enter");
    assert_eq!(snippet_stops(window, cx).len(), 2);
    key(cx, "escape");
    assert_eq!(snippet_stops(window, cx), []);
    assert!(front_text(window, cx).unwrap().contains("mtu 9212 \n"));
}

/// Tab at the end of a word asks srpls and puts its best suggestion in without showing a
/// list (`tabCompletion`), Tab again the next one in its place; when there is nothing to
/// put in, the tab is typed.
#[gpui::test]
fn tab_at_the_end_of_a_word_puts_the_best_suggestion_in(cx: &mut TestAppContext) {
    const CONFIG: &str = "configure {\n    port 1/1/c1 {\n        adm\n        a\n    }\n}\n";
    let fx = Fixture::start(|root| {
        std::fs::write(root.join("pe1.sros.cfg"), CONFIG).unwrap();
    });
    let line = FakeLine::default();
    let window = open_sr_config(&fx, &line, cx);
    line.take_sent();
    let key = |cx: &mut TestAppContext, keys: &str| {
        cx.simulate_keystrokes(window.into(), keys);
        cx.run_until_parked();
    };
    let word_end = CONFIG.find("adm").unwrap() + 3;
    place_cursor(window, word_end, cx);
    key(cx, "tab");
    assert_eq!(asked(&line), [(2, 11)]);
    // Nothing is typed while srpls is asked, and nothing shows.
    assert_eq!(front_text(window, cx).as_deref(), Some(CONFIG));
    pass(cx, 60);
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    answer(&line, is_completion, port_suggestions(2, 8, 11));
    cx.run_until_parked();
    assert_eq!(suggest_view(window, cx), SuggestView::Hidden);
    assert_eq!(
        front_text(window, cx).as_deref(),
        Some("configure {\n    port 1/1/c1 {\n        admin-state \n        a\n    }\n}\n")
    );
    assert_eq!(cursor(window, cx), Some(word_end + 9));

    // Tab again, with the cursor where that left it, puts the next row of that list in
    // its place, and Shift+Tab the one before; elsewhere Tab asks anew. (The word that
    // stands in the block already is the best, as in the list.)
    let now = front_text(window, cx).unwrap();
    let at = now.find("        a\n").unwrap() + 9;
    let with = |word: &str| Some(now.replace("        a\n", &format!("        {word}\n")));
    place_cursor(window, at, cx);
    line.take_sent();
    key(cx, "tab");
    assert_eq!(asked(&line), [(3, 9)]);
    answer(&line, is_completion, port_suggestions(3, 8, 9));
    cx.run_until_parked();
    assert_eq!(front_text(window, cx), with("admin-state "));
    key(cx, "tab");
    let block = format!("access {{\n{}\n{}}}", " ".repeat(20), " ".repeat(16));
    assert_eq!(front_text(window, cx), with(&block));
    assert_eq!(cursor(window, cx), Some(at - 1 + "access {\n".len() + 20));
    key(cx, "tab");
    assert_eq!(front_text(window, cx), with("apply-groups "));
    key(cx, "tab");
    assert_eq!(front_text(window, cx), with("admin-state "));
    key(cx, "shift-tab");
    assert_eq!(front_text(window, cx), with("apply-groups "));
    assert_eq!(cursor(window, cx), Some(at + 12));
    assert_eq!(asked(&line), [(3, 9)]);
    line.take_sent();
    key(cx, "left");
    key(cx, "tab");
    assert_eq!(asked(&line), [(3, 20)]);
    answer(&line, is_completion, serde_json::json!([]));
    cx.run_until_parked();
    assert_eq!(front_text(window, cx), with("apply-groups     "));

    // srpls has nothing for the word: Tab is the editor's.
    let end = CONFIG.find("c1 {").unwrap() + 2;
    place_cursor(window, end, cx);
    line.take_sent();
    key(cx, "tab");
    assert_eq!(asked(&line), [(1, 15)]);
    answer(&line, is_completion, serde_json::json!([]));
    cx.run_until_parked();
    let text = front_text(window, cx).unwrap();
    assert!(
        text.starts_with("configure {\n    port 1/1/c1  "),
        "{text:?}"
    );
    assert_eq!(asked(&line), [(1, 15)]);
}
