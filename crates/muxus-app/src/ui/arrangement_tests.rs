//! What the window's workspace saves of its arrangement, with the window on a backend: the
//! runtime hears of every change to the tabs, as upstream's does of every change to its store
//! (`useTabsStore.subscribe` in `workspace-persistence.ts`). And what a walk through the
//! window beside the client's showed to be different: the temporary tab of a file, the
//! shortcuts of a window in which what had the keyboard is no longer shown, the question
//! about unsaved files before the workspace dialog opens a workspace, the terminals of a
//! workspace that is opened over tabs of its own ids, the keyboard of a terminal chosen on a
//! New tab page, the special keys that the tab of a tool pane does not send, and the Escape
//! that closes the workspace dialog after its name field went.

// The fixture of the window's tests (`ui/shell_tests.rs` brings it in the same way): a
// second module of one file, which the tests of a file of their own cannot avoid.
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext, WindowHandle, px, size};
use muxus_app::data_source::BackendSource;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::sftp::docked::DockedEvent;
use muxus_app::features::sftp::editor::registry::{
    RemoteEditorHandle, UnsavedFile, register_remote_editor_in,
};
use muxus_app::features::sftp::panel::SftpPanelEvent;
use muxus_app::features::workspaces::WorkspaceDialog;
use muxus_app::features::workspaces::model::SAVE_DELAY;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::state::pane_actions;
use muxus_app::state::tab_state::Edge;
use muxus_app::state::tabs::{TabPatch, TabStatus};
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
use muxus_core::api::WorkspaceLayoutV1;
use support::{Fixture, allow_backend_threads, wait_until};

use super::shell::AppShell;

/// A main window on the fixture's backend whose workspace runtime has read what is stored.
fn window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    allow_backend_threads(cx);
    let backend = fx.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
        super::features::install(&backend, cx);
    });
    let backend = fx.backend.clone();
    let window = cx.add_window(move |window, cx| {
        let mut shell = AppShell::new(
            Arc::new(BackendSource::new(backend)),
            muxus_app::model::Catalog::default(),
            FolderPrefs::default(),
            Default::default(),
            window,
            cx,
        );
        shell.install_window_features(None, window, cx);
        shell
    });
    wait_until(cx, Duration::from_secs(20), "the workspaces", |cx| {
        window
            .update(cx, |shell, _, cx| {
                let workspaces = shell.workspaces.as_ref().expect("a workspace runtime");
                workspaces.read(cx).state().ready
            })
            .unwrap()
    });
    window
}

/// Tabs "a", "b"... of the host "box" that do not connect, the last one in front.
fn idle_tabs<const N: usize>(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
) -> [String; N] {
    window
        .update(cx, |shell, _, cx| {
            let ids = std::array::from_fn(|index| {
                let title = char::from(b'a' + index as u8).to_string();
                let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), title);
                if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
                    tab.connect_on_mount = false;
                }
                id
            });
            shell.tabs_changed(cx);
            ids
        })
        .unwrap()
}

fn pane_of(window: &WindowHandle<AppShell>, tab: &str, cx: &mut TestAppContext) -> String {
    window
        .update(cx, |shell, _, _| {
            shell.tabs.tab(tab).unwrap().pane_id.clone()
        })
        .unwrap()
}

/// The layout of the workspace the backend stored last.
fn stored(fx: &Fixture) -> Option<WorkspaceLayoutV1> {
    fx.runtime
        .block_on(fx.backend.latest_workspace())
        .unwrap()
        .map(|workspace| workspace.layout)
}

/// Let the autosave's delay pass until the stored layout is as `wanted` says.
fn wait_stored(
    fx: &Fixture,
    what: &str,
    cx: &mut TestAppContext,
    wanted: impl Fn(&WorkspaceLayoutV1) -> bool,
) {
    wait_until(cx, Duration::from_secs(5), what, |cx| {
        cx.executor().advance_clock(SAVE_DELAY);
        cx.run_until_parked();
        stored(fx).is_some_and(|layout| wanted(&layout))
    });
}

/// A click on a tab brings it to the front and changes nothing else. The window drew it and
/// never told the workspace runtime: the stored layout kept the pane that had the focus
/// before, and the tab that was in front, until something else changed the tabs.
#[gpui::test]
fn the_tab_a_click_brought_to_the_front_is_saved(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [a, b] = idle_tabs(&window, cx);
    let (pane_a, pane_b) = (pane_of(&window, &a, cx), pane_of(&window, &b, cx));
    wait_stored(&fx, "the two tabs to be saved", cx, |layout| {
        layout.active_pane_id.as_deref() == Some(pane_b.as_str())
    });

    window
        .update(cx, |shell, window, cx| shell.show_tab(&a, window, cx))
        .unwrap();
    wait_stored(&fx, "the tab in front to be saved", cx, |layout| {
        layout.active_pane_id.as_deref() == Some(pane_a.as_str())
    });
}

/// A tab put elsewhere in its row changes the order of the row and nothing else: no pane on
/// screen, no focus. The runtime was told of changes to those only, so the stored layout
/// kept the old order until something else changed.
#[gpui::test]
fn the_place_of_a_tab_in_its_row_is_saved(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [a, b, c] = idle_tabs(&window, cx);
    let order = |layout: &WorkspaceLayoutV1| -> Vec<String> {
        let mut focus: Vec<_> = layout.group_focus.iter().flatten().collect();
        focus.sort_by_key(|focus| focus.order);
        focus.iter().map(|focus| focus.tab_id.clone()).collect()
    };
    wait_stored(&fx, "the three tabs to be saved", cx, |layout| {
        order(layout) == [a.clone(), b.clone(), c.clone()]
    });

    window
        .update(cx, |shell, _, cx| {
            // All the window had to say of its tabs is said: what follows is the order alone.
            shell.tabs_changed(cx);
            assert!(shell.tabs.reorder_tab(&a, &b, Edge::After));
            shell.tabs_changed(cx);
        })
        .unwrap();
    wait_stored(&fx, "the order of the row to be saved", cx, |layout| {
        order(layout) == [b.clone(), a.clone(), c.clone()]
    });
}

/// Two frames: one lays the window out, the next is drawn with the sizes it had.
fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
    for _ in 0..2 {
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
    }
}

/// The files open on a tab: all of them, and the one that is only being looked at.
fn open_files(
    window: &WindowHandle<AppShell>,
    tab: &str,
    cx: &mut TestAppContext,
) -> (Vec<String>, Option<String>) {
    cx.run_until_parked();
    window
        .update(cx, |shell, _, _| {
            let tab = shell.tabs.tab(tab).unwrap();
            (tab.editor_paths.clone(), tab.preview_editor_path.clone())
        })
        .unwrap()
}

/// `files.md`, "Opening files": one click opens a file in a temporary tab that the next
/// file takes over, and a double-click keeps it. A files pane opened every file to stay, so
/// each click left one more tab.
#[gpui::test]
fn a_file_looked_at_in_a_files_pane_has_the_temporary_tab(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    for name in ["one.txt", "two.txt", "three.txt"] {
        std::fs::write(fx.scratch.path().join(name), "x").unwrap();
    }
    let window = window(&fx, cx);
    let folder = fx.scratch.path().to_string_lossy().into_owned();
    let tool = window
        .update(cx, |shell, _, cx| {
            let id = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::local_profile(),
                PaneTool::Files,
                "This computer",
                None,
                None,
                None,
            )
            .expect("the files pane");
            shell.tabs.update(
                &id,
                TabPatch {
                    terminal_cwd: Some(Some(folder.clone())),
                    ..TabPatch::default()
                },
            );
            shell.tabs_changed(cx);
            id
        })
        .unwrap();
    wait_until(cx, Duration::from_secs(30), "the listing", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        frames(&window, cx);
        window
            .update(cx, |shell, _, cx| {
                shell.files_pane(&tool).is_some_and(|panel| {
                    let names = panel.read(cx).entry_names();
                    names.iter().any(|name| name == "three.txt")
                })
            })
            .unwrap()
    });
    let panel = window
        .update(cx, |shell, _, _| shell.files_pane(&tool))
        .unwrap()
        .expect("the browser");
    let [one, two, three] =
        ["one.txt", "two.txt", "three.txt"].map(|name| format!("{folder}/{name}"));
    let emit = |event: SftpPanelEvent, cx: &mut TestAppContext| {
        panel.update(cx, |_, cx| cx.emit(event));
    };

    emit(SftpPanelEvent::PreviewFile(one.clone()), cx);
    assert_eq!(
        open_files(&window, &tool, cx),
        (vec![one.clone()], Some(one.clone()))
    );
    // The next file looked at takes the tab over.
    emit(SftpPanelEvent::PreviewFile(two.clone()), cx);
    assert_eq!(
        open_files(&window, &tool, cx),
        (vec![two.clone()], Some(two.clone()))
    );
    // A double-click keeps it, and the next file looked at has a tab of its own.
    emit(SftpPanelEvent::OpenFile(two.clone()), cx);
    assert_eq!(open_files(&window, &tool, cx), (vec![two.clone()], None));
    emit(SftpPanelEvent::PreviewFile(three.clone()), cx);
    assert_eq!(
        open_files(&window, &tool, cx),
        (vec![two, three.clone()], Some(three))
    );
}

/// The same from the sidebar's file browser, for the tab in front.
#[gpui::test]
fn a_file_looked_at_in_the_sidebar_has_the_temporary_tab(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [a] = idle_tabs(&window, cx);
    frames(&window, cx);
    let docked = window
        .update(cx, |shell, _, _| shell.docked_file_browser())
        .unwrap()
        .expect("the sidebar's browser");
    let look_at = |path: &str, cx: &mut TestAppContext| {
        let event = DockedEvent::Panel {
            tab_id: a.clone(),
            event: SftpPanelEvent::PreviewFile(path.to_owned()),
        };
        docked.update(cx, |_, cx| cx.emit(event));
    };

    look_at("/srv/one.txt", cx);
    look_at("/srv/two.txt", cx);
    assert_eq!(
        open_files(&window, &a, cx),
        (
            vec!["/srv/two.txt".to_owned()],
            Some("/srv/two.txt".to_owned())
        )
    );
}

/// Whether the window hears its shortcuts: "Toggle sidebar" is pressed, and pressed once more
/// where it was heard, so that the window is as before.
fn hears_its_shortcuts(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> bool {
    let chord = if cfg!(target_os = "macos") {
        "cmd-b"
    } else {
        "ctrl-alt-b"
    };
    let put_away = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.prefs.sidebar_collapsed)
            .unwrap()
    };
    let before = put_away(cx);
    cx.simulate_keystrokes((*window).into(), chord);
    frames(window, cx);
    let heard = put_away(cx) != before;
    if heard {
        cx.simulate_keystrokes((*window).into(), chord);
        frames(window, cx);
    }
    heard
}

fn launcher_open(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> bool {
    window
        .update(cx, |shell, _, _| {
            shell
                .overlays
                .iter()
                .any(|overlay| overlay.key == "launcher")
        })
        .unwrap()
}

fn tab_in_front(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) -> Option<String> {
    window
        .update(cx, |shell, _, _| shell.tabs.active_id.clone())
        .unwrap()
}

/// `App.tsx` listens for the shortcuts on the document, so no state of the window is deaf to
/// them. Here they are heard by what has the keyboard and the window around it: a terminal
/// that had the keyboard and went behind a tab with nothing to take it (a files pane) kept
/// it, and the window heard no shortcut until something was clicked.
#[gpui::test]
fn the_window_hears_its_shortcuts_when_what_had_the_keyboard_is_no_longer_shown(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [a] = idle_tabs(&window, cx);
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| shell.focus_terminal(&a, window, cx))
        .unwrap();
    frames(&window, cx);
    let on_terminal = window
        .update(cx, |shell, window, cx| {
            shell
                .terminal_of(&a)
                .is_some_and(|view| view.read(cx).focus_handle().is_focused(window))
        })
        .unwrap();
    assert!(on_terminal, "the terminal has the keyboard");
    assert!(hears_its_shortcuts(&window, cx));

    // A files pane as the next tab of the row comes to the front.
    let tool = window
        .update(cx, |shell, _, cx| {
            let id = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::local_profile(),
                PaneTool::Files,
                "This computer",
                None,
                None,
                None,
            )
            .expect("the files pane");
            shell.tabs_changed(cx);
            id
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(tab_in_front(&window, cx), Some(tool));
    assert!(
        hears_its_shortcuts(&window, cx),
        "with a files pane in front"
    );
    // "Next tab" goes on to the terminal, which takes the keyboard again.
    cx.simulate_keystrokes(window.into(), "ctrl-pagedown");
    frames(&window, cx);
    assert_eq!(tab_in_front(&window, cx), Some(a.clone()));
    assert!(hears_its_shortcuts(&window, cx));
}

/// An empty window hears its shortcuts from its first frame, and after each thing that takes
/// the keyboard away: a dialog that closed, the last tab that closed, the window coming to
/// the front again.
#[gpui::test]
fn an_empty_window_hears_its_shortcuts(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    // No frame but the first: nothing was clicked, nothing asked for the keyboard.
    cx.run_until_parked();
    assert_eq!(tab_in_front(&window, cx), None);
    assert!(hears_its_shortcuts(&window, cx), "as it opened");

    // The quick launcher by its shortcut, and closed again.
    let launcher = if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    };
    for round in ["first", "second"] {
        cx.simulate_keystrokes(window.into(), launcher);
        frames(&window, cx);
        assert!(launcher_open(&window, cx), "the launcher, {round}");
        cx.simulate_keystrokes(window.into(), "escape");
        frames(&window, cx);
        assert!(!launcher_open(&window, cx));
        assert!(hears_its_shortcuts(&window, cx), "after the launcher");
    }

    // The last tab closes while its terminal has the keyboard.
    let [a] = idle_tabs(&window, cx);
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| shell.focus_terminal(&a, window, cx))
        .unwrap();
    frames(&window, cx);
    window
        .update(cx, |shell, _, cx| shell.close_tabs_now(&[a], cx))
        .unwrap();
    frames(&window, cx);
    assert_eq!(tab_in_front(&window, cx), None);
    assert!(hears_its_shortcuts(&window, cx), "after the last tab");
    cx.simulate_keystrokes(window.into(), launcher);
    frames(&window, cx);
    assert!(launcher_open(&window, cx), "the launcher, with no tab left");
    cx.simulate_keystrokes(window.into(), "escape");
    frames(&window, cx);

    // Another window was in front, and this one is again.
    VisualTestContext::from_window(window.into(), cx).deactivate_window();
    frames(&window, cx);
    window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    frames(&window, cx);
    assert!(hears_its_shortcuts(&window, cx), "in front again");
}

/// `leavesKeyboard`: a tab that comes to the front by itself leaves the keyboard with whoever
/// types elsewhere, and nobody does while the document's body has it. Here the body's stand-in
/// counted as a place someone types in, so the tab that came to the front took no keyboard.
#[gpui::test]
fn a_tab_that_comes_to_the_front_by_itself_takes_the_keyboard_from_the_body(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [a, b] = idle_tabs(&window, cx);
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| {
            let body = shell.body_focus.clone();
            window.focus(&body, cx);
        })
        .unwrap();
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| {
            shell.tab_closes_by_itself(&b, window, cx);
            shell.request_close_tabs(vec![b.clone()], window, cx);
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(tab_in_front(&window, cx), Some(a.clone()));
    let on_terminal = window
        .update(cx, |shell, window, cx| {
            shell
                .terminal_of(&a)
                .is_some_and(|view| view.read(cx).focus_handle().is_focused(window))
        })
        .unwrap();
    assert!(
        on_terminal,
        "the tab that came to the front has the keyboard"
    );
}

/// The editor of a tab with one file nobody saved.
struct EditedFile;

impl RemoteEditorHandle for EditedFile {
    fn unsaved(&self) -> Vec<UnsavedFile> {
        vec![UnsavedFile::new("notes.txt", "/srv")]
    }

    fn close_active(&self) -> bool {
        false
    }
}

/// `openWorkspaceHere`: a workspace opened in the workspace dialog takes the place of the
/// window's tabs, so their files with unsaved changes are asked about first, as they are when
/// the top bar's menu opens it. The dialog opened the workspace without asking, and the
/// question, where one was asked, was drawn under the dialog.
#[gpui::test]
fn the_workspace_dialog_asks_about_unsaved_files_before_a_workspace_opens(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [a] = idle_tabs(&window, cx);
    frames(&window, cx);
    wait_stored(&fx, "the workspace the window saves by itself", cx, |_| {
        true
    });
    let workspaces = window
        .update(cx, |shell, _, _| shell.workspaces.clone())
        .unwrap()
        .expect("a workspace runtime");
    // A copy is the workspace that is open; the first one is the one to go to.
    workspaces.update(cx, |workspaces, cx| workspaces.save_as("Lab", cx).detach());
    let open = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| workspaces.state().active_name.clone())
    };
    wait_until(cx, Duration::from_secs(20), "the copy", |cx| {
        open(cx) == "Lab"
    });

    // A file of the tab has changes nobody saved.
    let key = window
        .update(cx, |_, window, _| {
            window.window_handle().window_id().as_u64()
        })
        .unwrap();
    let edited = register_remote_editor_in(Some(key), &a, Rc::new(EditedFile));
    window
        .update(cx, |shell, window, cx| shell.open_workspaces(window, cx))
        .unwrap();
    frames(&window, cx);
    let dialog = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let overlay = shell
                    .overlays
                    .iter()
                    .find(|overlay| overlay.key == "workspaces");
                overlay.and_then(|overlay| overlay.view.clone().downcast::<WorkspaceDialog>().ok())
            })
            .unwrap()
    };
    let other = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| {
            let saved = workspaces.state().workspaces.iter();
            saved
                .clone()
                .find(|workspace| workspace.name != "Lab")
                .cloned()
        })
    };
    wait_until(cx, Duration::from_secs(20), "the saved workspaces", |cx| {
        other(cx).is_some()
    });
    let first = other(cx).expect("the first workspace");
    let question = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                let host = shell.features.dialog_host.as_ref()?;
                host.read(cx).title().map(str::to_owned)
            })
            .unwrap()
    };
    let click_its_row = |cx: &mut TestAppContext| {
        let dialog = dialog(cx).expect("the workspace dialog");
        dialog.update(cx, |dialog, cx| dialog.request_open(&first.id, cx));
        frames(&window, cx);
    };

    click_its_row(cx);
    wait_until(cx, Duration::from_secs(5), "the question", |cx| {
        frames(&window, cx);
        question(cx).is_some()
    });
    assert_eq!(
        question(cx).as_deref(),
        Some("Discard changes to notes.txt?")
    );
    assert_eq!(open(cx), "Lab", "nothing is opened while the question is");
    // Escape keeps the file, the workspace and the dialog.
    cx.simulate_keystrokes(window.into(), "escape");
    frames(&window, cx);
    assert_eq!(question(cx), None);
    assert_eq!(open(cx), "Lab");
    assert!(dialog(cx).is_some());

    // With nothing unsaved the workspace opens.
    drop(edited);
    click_its_row(cx);
    wait_until(cx, Duration::from_secs(20), "the workspace", |cx| {
        open(cx) == first.name
    });
    assert_eq!(question(cx), None);
}

/// `key={`${restoreCount}:${tab.id}`}` of `PaneCanvas.tsx`: a workspace that is opened takes
/// the place of the window's tabs, and a tab of it may have the id of one that is open, as
/// every tab of a copy of the open workspace has. The window kept such a tab's terminal: the
/// session that the question had said would end went on, under a tab that waited for a
/// connection nobody made.
#[gpui::test]
fn a_workspace_opened_over_tabs_of_its_ids_starts_their_terminals_over(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [a] = idle_tabs(&window, cx);
    frames(&window, cx);
    wait_stored(&fx, "the workspace the window saves by itself", cx, |_| {
        true
    });
    let workspaces = window
        .update(cx, |shell, _, _| shell.workspaces.clone())
        .unwrap()
        .expect("a workspace runtime");
    // A copy is the workspace that is open: its tab has the id of the first one's.
    workspaces.update(cx, |workspaces, cx| workspaces.save_as("Lab", cx).detach());
    let open = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| workspaces.state().active_name.clone())
    };
    wait_until(cx, Duration::from_secs(20), "the copy", |cx| {
        open(cx) == "Lab"
    });
    let other = |cx: &mut TestAppContext| {
        workspaces.read_with(cx, |workspaces, _| {
            let saved = workspaces.state().workspaces.iter();
            saved
                .clone()
                .find(|workspace| workspace.name != "Lab")
                .cloned()
        })
    };
    wait_until(cx, Duration::from_secs(20), "the saved workspaces", |cx| {
        other(cx).is_some()
    });
    let first = other(cx).expect("the first workspace");
    let terminal = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let terminal = shell.terminals.get(&a)?;
                Some(terminal.generation)
            })
            .unwrap()
    };
    let before = terminal(cx).expect("the tab's terminal");

    // Restored tabs of other computers wait for a key here, so that nothing is dialed.
    window
        .update(cx, |shell, _, cx| {
            shell.prefs.auto_reconnect_remote = false;
            shell.tabs_changed(cx);
        })
        .unwrap();
    workspaces.update(cx, |workspaces, cx| workspaces.open(&first.id, cx).detach());
    wait_until(cx, Duration::from_secs(20), "the workspace", |cx| {
        open(cx) == first.name
    });
    frames(&window, cx);
    let after = terminal(cx).expect("the restored tab's terminal");
    assert_ne!(
        after, before,
        "the terminal of the tab before is not the restored tab's"
    );
}

/// `term.focus()` of a terminal that mounts in the active tab: a pane that asks what to show
/// (New tab, a new tab view) becomes the terminal that is chosen on its page, under the id it
/// has. The window had noted that tab as the one with the keyboard while it had no terminal,
/// so the terminal that came was given none, and what was typed went nowhere.
#[gpui::test]
fn a_terminal_chosen_on_a_new_tab_page_has_the_keyboard(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [_a] = idle_tabs(&window, cx);
    frames(&window, cx);
    // "New tab": the tab that asks what to show, in front.
    let asks = window
        .update(cx, |shell, _, cx| {
            pane_actions::choose_pane(&mut shell.tabs, None, PaneDirection::Right);
            shell.tabs_changed(cx);
            shell.tabs.active_id.clone().expect("the tab that asks")
        })
        .unwrap();
    frames(&window, cx);
    window
        .update(cx, |shell, window, cx| {
            let shown = shell.new_pane_shown(&asks, window, cx).expect("the page");
            let cards = shown
                .page
                .sections
                .iter()
                .flat_map(|section| &section.cards);
            let terminal = cards
                .clone()
                .find(|card| card.label == "Terminal")
                .expect("the card of a terminal");
            shell.run_new_pane_pick(&shown.place, terminal.pick.clone(), window, cx);
            // No shell is started in a test.
            for tab in &mut shell.tabs.tabs {
                tab.connect_on_mount = false;
            }
        })
        .unwrap();
    frames(&window, cx);
    assert_eq!(tab_in_front(&window, cx), Some(asks.clone()));
    let on_terminal = window
        .update(cx, |shell, window, cx| {
            shell
                .terminal_of(&asks)
                .is_some_and(|view| view.read(cx).focus_handle().is_focused(window))
        })
        .unwrap();
    assert!(on_terminal, "the terminal that was chosen has the keyboard");
}

/// `supportsSpecialKeys`: a pane that shows a tool of its session (`tab.tool`) is not the
/// session's terminal, so the menu of its tab has no "Send special key". The window took every
/// tab for a terminal, and the tab of a file browser offered the keys of one.
#[gpui::test]
fn the_tab_of_a_tool_pane_sends_no_special_keys(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    let [terminal] = idle_tabs(&window, cx);
    let tool = window
        .update(cx, |shell, _, cx| {
            let connected = TabPatch {
                status: Some(TabStatus::Connected),
                ..TabPatch::default()
            };
            shell.tabs.update(&terminal, connected);
            let id = pane_actions::open_tool(
                &mut shell.tabs,
                &muxus_app::model::local_profile(),
                PaneTool::Files,
                "This computer",
                None,
                None,
                None,
            )
            .expect("the files pane");
            shell.tabs_changed(cx);
            id
        })
        .unwrap();
    // A tool of this computer is connected as it is.
    wait_until(cx, Duration::from_secs(20), "the files pane", |cx| {
        frames(&window, cx);
        window
            .update(cx, |shell, _, _| {
                shell.tabs.tab(&tool).unwrap().status == TabStatus::Connected
            })
            .unwrap()
    });
    let sends = |tab: &str, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.can_send_special_key(tab))
            .unwrap()
    };
    assert!(sends(&terminal, cx), "a connected terminal takes them");
    assert!(
        !sends(&tool, cx),
        "a tool pane has no terminal to take them"
    );
}

/// The client's dialog keeps the keyboard inside itself: when the field for a workspace's name
/// goes (the name was saved, or given up with Escape), the next Escape closes the dialog. Here
/// the keyboard stayed with the field that was no longer shown, so the dialog heard no key
/// until it was clicked, and under a dialog the window's shortcuts stand down.
#[gpui::test]
fn the_workspace_dialog_hears_escape_after_its_name_field_went(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = window(&fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    let [_a] = idle_tabs(&window, cx);
    frames(&window, cx);
    wait_stored(&fx, "the workspace the window saves by itself", cx, |_| {
        true
    });
    window
        .update(cx, |shell, window, cx| shell.open_workspaces(window, cx))
        .unwrap();
    frames(&window, cx);
    let dialog = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                let overlay = shell
                    .overlays
                    .iter()
                    .find(|overlay| overlay.key == "workspaces");
                overlay.and_then(|overlay| overlay.view.clone().downcast::<WorkspaceDialog>().ok())
            })
            .unwrap()
    };
    // "Save a copy as…": the field for the name has the keyboard.
    let open = dialog(cx).expect("the workspace dialog");
    window
        .update(cx, |_, window, cx| {
            open.update(cx, |dialog, cx| dialog.begin_save_as(window, cx));
        })
        .unwrap();
    frames(&window, cx);
    // Escape gives the name up and leaves the dialog open.
    cx.simulate_keystrokes(window.into(), "escape");
    frames(&window, cx);
    assert!(dialog(cx).is_some(), "the first Escape is the field's");
    // The next one closes the dialog.
    cx.simulate_keystrokes(window.into(), "escape");
    frames(&window, cx);
    assert!(dialog(cx).is_none(), "the dialog hears the next Escape");
}
