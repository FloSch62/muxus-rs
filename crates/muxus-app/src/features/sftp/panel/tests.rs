//! One remote operation at a time. A rename, new folder or delete started while a transfer
//! ran used to clear `busy` when it finished, under the transfer still going, so the next
//! transfer took its place and so cancelled the first one without a word. And a transfer is
//! the window's: it goes on without the pane it was started in.

use std::cell::{Cell, RefCell};
use std::future::Future;

use gpui::{TestAppContext, WindowHandle};
use muxus_session::{Backend, BackendOptions};
use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;

use super::super::view::FileBrowserView;
use super::*;

const WAIT: &str = "Wait for the current file operation to finish.";

struct Harness {
    window: WindowHandle<SftpPanel>,
    notes: Rc<RefCell<Vec<String>>>,
    _data: tempfile::TempDir,
    _home: tempfile::TempDir,
}

impl Harness {
    /// A panel on a sandboxed backend. Its connection does not exist: nothing here reaches a
    /// server, the operations are stand-ins the test finishes when it wants.
    fn start(cx: &mut TestAppContext) -> Self {
        Self::start_on("no-connection", cx)
    }

    /// One more panel on the files of `conn_id`.
    fn open(conn_id: &str, cx: &mut TestAppContext) -> WindowHandle<SftpPanel> {
        let options = SftpPanelOptions::new(conn_id);
        let window = cx.add_window(|window, cx| SftpPanel::new(options, window, cx));
        cx.run_until_parked();
        window
    }

    fn start_on(conn_id: &str, cx: &mut TestAppContext) -> Self {
        let data = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let backend =
            Backend::start_blocking(BackendOptions::sandbox(data.path(), home.path())).unwrap();
        // The backend answers the panel's first listing from its own threads.
        cx.executor().allow_parking();
        let notes: Rc<RefCell<Vec<String>>> = Rc::default();
        let sink = notes.clone();
        cx.update(|cx| {
            muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
            super::super::services::init(
                backend,
                Rc::new(move |_, message, _, _| sink.borrow_mut().push(message.to_string())),
                cx,
            );
        });
        let window = Self::open(conn_id, cx);
        Self {
            window,
            notes,
            _data: data,
            _home: home,
        }
    }

    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut SftpPanel, &mut Window, &mut Context<SftpPanel>) -> R,
    ) -> R {
        self.window.update(cx, f).unwrap()
    }

    fn warnings(&self) -> usize {
        self.notes
            .borrow()
            .iter()
            .filter(|note| *note == WAIT)
            .count()
    }
}

/// An operation that finishes when the returned sender sends, and then sets `done`.
fn held_operation(
    done: Rc<Cell<bool>>,
) -> (
    async_channel::Sender<()>,
    impl Future<Output = Result<(), ApiError>> + 'static,
) {
    let (release, gate) = async_channel::bounded::<()>(1);
    let operation = async move {
        let _ = gate.recv().await;
        done.set(true);
        Ok(())
    };
    (release, operation)
}

fn file(name: &str) -> SftpEntry {
    SftpEntry {
        name: name.into(),
        kind: SftpEntryType::File,
        size: Some(1),
        mtime_ms: None,
        mode: None,
        owner: None,
        group: None,
        target: None,
        download_ticket: None,
    }
}

/// The row of a file of the folder on show.
fn row(name: &str) -> FileRow {
    FileRow {
        key: name.into(),
        entry: file(name),
        path: format!("/srv/{name}"),
        depth: 0,
        expanded: false,
        loading: false,
    }
}

#[gpui::test]
fn a_second_operation_waits_for_the_first(cx: &mut TestAppContext) {
    let panel = Harness::start(cx);
    let (first_done, second_ran) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let (release, first) = held_operation(first_done.clone());
    let second = {
        let second_ran = second_ran.clone();
        async move {
            second_ran.set(true);
            Ok(())
        }
    };
    panel.update(cx, |panel, _, cx| {
        panel.run(first, cx);
        panel.run(second, cx);
    });
    cx.run_until_parked();
    assert!(
        !second_ran.get(),
        "the second operation ran beside the first"
    );
    assert_eq!(panel.warnings(), 1);
    assert!(panel.update(cx, |panel, _, _| panel.busy));

    release.try_send(()).unwrap();
    cx.run_until_parked();
    assert!(first_done.get());
    assert!(!second_ran.get());
    assert!(!panel.update(cx, |panel, _, _| panel.busy));
}

fn download(name: &str) -> TransferProgressState {
    TransferProgressState::starting(TransferDirection::Download, name.to_string(), Some(1))
}

/// The id of the transfer in the pane's slot.
fn in_flight(panel: &Harness, cx: &mut TestAppContext) -> Option<u64> {
    panel.update(cx, |panel, _, cx| {
        let transfers = services(cx).transfers.read(cx);
        transfers.get(&panel.transfer_slot()).map(|shown| shown.id)
    })
}

#[gpui::test]
fn a_transfer_in_flight_outlives_a_rename_and_the_next_transfer(cx: &mut TestAppContext) {
    let panel = Harness::start(cx);
    // A transfer in flight, as the window holds one in the pane's slot.
    let run = panel.update(cx, |panel, _, cx| {
        panel.start_transfer(download("a.txt"), cx)
    });
    assert_eq!(in_flight(&panel, cx), Some(run.id()));

    // New folder, rename and delete do not even ask.
    panel.update(cx, |panel, window, cx| {
        panel.mkdir(window, cx);
        panel.rename(row("a.txt"), window, cx);
        panel.remove(vec![row("a.txt")], window, cx);
        assert!(!panel.dialogs.is_open());
    });
    assert_eq!(panel.warnings(), 3);

    // An operation that gets here anyway (its dialog was answered after the transfer
    // started) is refused, and does not end the transfer when it would finish.
    let ran = Rc::new(Cell::new(false));
    let operation = {
        let ran = ran.clone();
        async move {
            ran.set(true);
            Ok(())
        }
    };
    panel.update(cx, |panel, _, cx| panel.run(operation, cx));
    cx.run_until_parked();
    assert!(!ran.get());
    assert!(panel.update(cx, |panel, _, cx| panel.is_busy(cx)));

    // So the next transfer cannot take the slot from the one in flight.
    panel.update(cx, |panel, _, cx| {
        panel.open_copy_of(
            file("b.txt"),
            "/b.txt".into(),
            muxus_core::api::LocalOpenTarget::Default,
            cx,
        );
    });
    assert_eq!(in_flight(&panel, cx), Some(run.id()));
    assert_eq!(panel.warnings(), 5);

    cx.update(|cx| run.end(false, cx));
    assert_eq!(in_flight(&panel, cx), None);
    assert!(!panel.update(cx, |panel, _, cx| panel.is_busy(cx)));
}

#[gpui::test]
fn a_transfer_goes_on_when_its_pane_is_closed(cx: &mut TestAppContext) {
    // This computer's files: there is no connection to hold on to, or to lose.
    let panel = Harness::start_on(LOCAL_FILES_CONNECTION, cx);
    let (slot, run) = panel.update(cx, |panel, _, cx| {
        (
            panel.transfer_slot(),
            panel.start_transfer(download("a.txt"), cx),
        )
    });
    // On screen, the pane reports it; the corner of the window has nothing to show.
    let unseen =
        |cx: &mut TestAppContext| cx.update(|cx| services(cx).transfers.read(cx).unseen().count());
    assert_eq!(unseen(cx), 0);

    panel
        .window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    let (id, stopped) = cx.update(|cx| {
        let transfers = services(cx).transfers.read(cx);
        let shown = transfers
            .get(&slot)
            .expect("the transfer of the closed pane");
        (shown.id, shown.stop().is_stopped())
    });
    assert_eq!(id, run.id());
    assert!(!stopped, "closing the pane stopped its transfer");
    assert_eq!(unseen(cx), 1);

    // The next pane on these files finds it, and waits for it like the first one did.
    let next = Harness::open(LOCAL_FILES_CONNECTION, cx);
    assert_eq!(unseen(cx), 0);
    assert!(
        next.update(cx, |panel, _, cx| {
            panel.is_busy(cx) && panel.transfer_state(cx).is_some()
        })
        .unwrap()
    );
    cx.update(|cx| run.end(false, cx));
    assert!(!next.update(cx, |panel, _, cx| panel.is_busy(cx)).unwrap());
}

// --- the listing's views -----------------------------------------------------------------

/// A panel on this computer's files, which are the sandbox's home: `logs/nginx/access.log`,
/// `logs/app.log`, `notes.txt` and `readme.txt`.
fn local_panel(cx: &mut TestAppContext) -> Harness {
    let data = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("logs/nginx")).unwrap();
    for file in [
        "logs/nginx/access.log",
        "logs/app.log",
        "notes.txt",
        "readme.txt",
    ] {
        std::fs::write(home.path().join(file), b"x").unwrap();
    }
    let backend =
        Backend::start_blocking(BackendOptions::sandbox(data.path(), home.path())).unwrap();
    cx.executor().allow_parking();
    let notes: Rc<RefCell<Vec<String>>> = Rc::default();
    let sink = notes.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        super::super::services::init(
            backend,
            Rc::new(move |_, message, _, _| sink.borrow_mut().push(message.to_string())),
            cx,
        );
    });
    let window = Harness::open(LOCAL_FILES_CONNECTION, cx);
    let harness = Harness {
        window,
        notes,
        _data: data,
        _home: home,
    };
    harness.wait_for_rows(&["logs", "notes.txt", "readme.txt"], cx);
    harness
}

impl Harness {
    fn keys(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.update(cx, |panel, _, _| panel.entry_names())
    }

    /// The backend lists on its own threads: wait until the rows are these.
    fn wait_for_rows(&self, keys: &[&str], cx: &mut TestAppContext) {
        for _ in 0..500 {
            cx.run_until_parked();
            if self.keys(cx) == keys {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the rows are {:?}, not {keys:?}", self.keys(cx));
    }

    fn press(&self, key: &'static str, cx: &mut TestAppContext) {
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        self.update(cx, |panel, window, cx| {
            panel.on_listing_key(&event, window, cx)
        });
        cx.run_until_parked();
    }

    fn selected(&self, cx: &mut TestAppContext) -> Vec<String> {
        self.update(cx, |panel, _, _| panel.selected_names())
    }
}

#[gpui::test]
fn the_tree_opens_folders_in_place_and_closes_what_they_showed(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, _, cx| {
        panel.set_view(FileBrowserView::Tree, cx);
        panel.toggle_folder("logs", cx);
    });
    panel.wait_for_rows(
        &[
            "logs",
            "logs/nginx",
            "logs/app.log",
            "notes.txt",
            "readme.txt",
        ],
        cx,
    );
    panel.update(cx, |panel, _, cx| panel.toggle_folder("logs/nginx", cx));
    panel.wait_for_rows(
        &[
            "logs",
            "logs/nginx",
            "logs/nginx/access.log",
            "logs/app.log",
            "notes.txt",
            "readme.txt",
        ],
        cx,
    );
    // A row of the tree is where it is, however deep: what is done to it is done there.
    panel.update(cx, |panel, _, cx| {
        panel.select("logs/nginx/access.log", cx);
        let row = panel.single_row().expect("one row");
        assert_eq!(row.depth, 2);
        assert_eq!(row.entry.name, "access.log");
        assert!(row.path.ends_with("/logs/nginx/access.log"), "{}", row.path);
        assert_eq!(panel.expanded_folders(), ["logs", "logs/nginx"]);
    });
    // What a folder showed closes with it, so opening it again starts tidy.
    panel.update(cx, |panel, _, cx| panel.toggle_folder("logs", cx));
    assert_eq!(panel.keys(cx), ["logs", "notes.txt", "readme.txt"]);
    panel.update(cx, |panel, _, _| {
        assert!(panel.expanded_folders().is_empty());
        assert!(panel.selected_names().is_empty());
    });
}

#[gpui::test]
fn the_other_views_show_the_folder_alone(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, _, cx| {
        panel.set_view(FileBrowserView::Tree, cx);
        panel.toggle_folder("logs", cx);
    });
    panel.wait_for_rows(
        &[
            "logs",
            "logs/nginx",
            "logs/app.log",
            "notes.txt",
            "readme.txt",
        ],
        cx,
    );
    for view in [
        FileBrowserView::Icons,
        FileBrowserView::LargeIcons,
        FileBrowserView::Details,
    ] {
        panel.update(cx, |panel, _, cx| panel.set_view(view, cx));
        assert_eq!(
            panel.keys(cx),
            ["logs", "notes.txt", "readme.txt"],
            "{view:?}"
        );
    }
}

#[gpui::test]
fn the_arrows_move_through_the_listing_and_typing_finds_a_name(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.press("down", cx);
    assert_eq!(panel.selected(cx), ["logs"]);
    panel.press("down", cx);
    assert_eq!(panel.selected(cx), ["notes.txt"]);
    // Shift takes the rows between along.
    panel.press("shift-down", cx);
    assert_eq!(panel.selected(cx), ["notes.txt", "readme.txt"]);
    panel.press("home", cx);
    assert_eq!(panel.selected(cx), ["logs"]);
    panel.press("end", cx);
    assert_eq!(panel.selected(cx), ["readme.txt"]);
    // A letter finds the next name that starts with it, and walks on when typed again.
    panel.update(cx, |panel, _, _| panel.list.forget_typed());
    panel.press("n", cx);
    assert_eq!(panel.selected(cx), ["notes.txt"]);
    panel.update(cx, |panel, _, _| panel.list.forget_typed());
    panel.press("l", cx);
    assert_eq!(panel.selected(cx), ["logs"]);
}

#[gpui::test]
fn the_trees_arrows_open_close_and_step_out(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, _, cx| panel.set_view(FileBrowserView::Tree, cx));
    panel.press("down", cx);
    panel.press("right", cx);
    panel.wait_for_rows(
        &[
            "logs",
            "logs/nginx",
            "logs/app.log",
            "notes.txt",
            "readme.txt",
        ],
        cx,
    );
    // Right again goes into the folder; left on what it holds steps out to it.
    panel.press("right", cx);
    assert_eq!(panel.selected(cx), ["logs/nginx"]);
    panel.press("down", cx);
    assert_eq!(panel.selected(cx), ["logs/app.log"]);
    panel.press("left", cx);
    assert_eq!(panel.selected(cx), ["logs"]);
    panel.press("left", cx);
    assert_eq!(panel.keys(cx), ["logs", "notes.txt", "readme.txt"]);
}

#[gpui::test]
fn enter_and_backspace_go_into_a_folder_and_back_out(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.press("down", cx);
    panel.press("enter", cx);
    panel.wait_for_rows(&["nginx", "app.log"], cx);
    panel.press("backspace", cx);
    panel.wait_for_rows(&["logs", "notes.txt", "readme.txt"], cx);
}

/// What the pane's other side is called, as its copy button says it.
fn peer_label(panel: &SftpPanel) -> Option<String> {
    panel.peer.as_ref().map(|peer| peer.label.clone())
}

#[gpui::test]
fn the_second_side_shows_this_computers_files_and_each_side_names_the_other(
    cx: &mut TestAppContext,
) {
    let panel = Harness::start(cx);
    panel.update(cx, |panel, window, cx| {
        assert!(!panel.shows_second_side(cx));
        panel.set_second_side(true, cx);
        panel.sync_sides(window, cx);
    });
    let beside = panel
        .update(cx, |panel, _, _| panel.second_side().cloned())
        .expect("a second side");
    panel.update(cx, |panel, _, cx| {
        // The session's files stay where they are, and learn where copies go.
        assert_eq!(peer_label(panel).as_deref(), Some("this computer"));
        assert_eq!(
            panel.peer.as_ref().map(|peer| peer.arrow),
            Some("ArrowBack")
        );
        assert_eq!(
            panel.transfer_slot(),
            pane_slot("no-connection", PaneSide::Session)
        );
        let beside = beside.read(cx);
        assert_eq!(beside.conn_id(), LOCAL_FILES_CONNECTION);
        assert_eq!(peer_label(beside).as_deref(), Some("Remote host"));
        assert_eq!(
            beside.peer.as_ref().map(|peer| peer.arrow),
            Some("ArrowForward")
        );
        // Its transfers are its own, and the editor in reach edits the session's files.
        assert_eq!(
            beside.transfer_slot(),
            pane_slot(LOCAL_FILES_CONNECTION, PaneSide::Beside)
        );
        assert!(!beside.options.opens_files);
        assert!(beside.options.terminal_uploads);
        // The second side has no side of its own.
        assert!(!beside.shows_second_side(cx));
    });
    // Hidden, the side is gone and nothing is copied anywhere.
    panel.update(cx, |panel, window, cx| {
        panel.set_second_side(false, cx);
        panel.sync_sides(window, cx);
        assert!(panel.second_side().is_none());
        assert!(panel.peer.is_none());
    });
}

#[gpui::test]
fn two_sides_of_the_same_files_call_each_other_the_other_side(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, window, cx| {
        panel.set_second_side(true, cx);
        panel.sync_sides(window, cx);
        assert_eq!(peer_label(panel).as_deref(), Some("the other side"));
        let beside = panel.second_side().expect("a second side").read(cx);
        assert_eq!(peer_label(beside).as_deref(), Some("the other side"));
        // One connection's files: its editor is in reach from both sides, and the session's
        // side reports the uploads of its terminals.
        assert!(beside.options.opens_files);
        assert!(!beside.options.terminal_uploads);
    });
}

#[gpui::test]
fn a_side_whose_connection_is_gone_shows_no_files(cx: &mut TestAppContext) {
    use super::super::file_side::{FileSideSession, FileSideStatus};

    let panel = local_panel(cx);
    panel.update(cx, |panel, window, cx| {
        let store = panel.side_store().clone();
        store.update(cx, |side, cx| {
            side.show_session(
                &FileSideSession {
                    conn_id: "gone".into(),
                    label: "web-02".into(),
                    profile: None,
                    tab_id: Some("tab-2".into()),
                },
                cx,
            )
        });
        panel.set_second_side(true, cx);
        panel.sync_sides(window, cx);
        let side = store.read(cx).side().clone();
        assert_eq!(side.status, FileSideStatus::Lost);
        assert_eq!(side.status_text(), "The connection was lost.");
        assert!(panel.second_side().is_none());
        assert!(panel.peer.is_none());
        // Hiding the side lets go of what it showed: this computer's files are next.
        panel.set_second_side(false, cx);
        assert_eq!(store.read(cx).side().key, LOCAL_FILES_CONNECTION);
    });
}

#[gpui::test]
fn a_browser_opens_where_it_was_left_with_its_tree_as_it_was(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, _, cx| {
        panel.set_view(FileBrowserView::Tree, cx);
        panel.toggle_folder("logs", cx);
    });
    let opened = [
        "logs",
        "logs/nginx",
        "logs/app.log",
        "notes.txt",
        "readme.txt",
    ];
    panel.wait_for_rows(&opened, cx);
    let left = panel.update(cx, |panel, _, _| panel.place_now());
    assert_eq!(left.expanded, ["logs"]);
    assert_eq!(left.followed_path, None);

    // Another browser of the same files starts there.
    let mut options = SftpPanelOptions::new(LOCAL_FILES_CONNECTION);
    options.place = Some(left.clone());
    let window = cx.add_window(|window, cx| {
        let mut panel = SftpPanel::new(options, window, cx);
        panel.set_view(FileBrowserView::Tree, cx);
        panel
    });
    let again = Harness {
        window,
        notes: Rc::default(),
        _data: tempfile::tempdir().unwrap(),
        _home: tempfile::tempdir().unwrap(),
    };
    again.wait_for_rows(&opened, cx);
    assert_eq!(again.update(cx, |panel, _, _| panel.place_now()), left);

    // And one that shows another tab's files of the connection goes where that tab left it.
    let inside = SftpPlace::at(format!("{}/logs", left.path));
    again.update(cx, |panel, window, cx| {
        panel.go_to_place(Some("tab-2".into()), Some(&inside), window, cx)
    });
    again.wait_for_rows(&["nginx", "app.log"], cx);
    again.update(cx, |panel, window, cx| {
        panel.go_to_place(Some("tab-1".into()), Some(&left), window, cx)
    });
    again.wait_for_rows(&opened, cx);
}

#[gpui::test]
fn what_is_dragged_from_one_side_is_copied_into_the_folder_of_the_other(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    panel.update(cx, |panel, window, cx| {
        panel.set_second_side(true, cx);
        panel.sync_sides(window, cx);
    });
    let beside = panel
        .update(cx, |panel, _, _| panel.second_side().cloned())
        .expect("a second side");
    // The second side goes into `logs`.
    panel.update(cx, |panel, window, cx| {
        let logs = format!("{}/logs", panel.current_path());
        beside.update(cx, |beside, cx| beside.navigate_to(logs, window, cx));
    });
    for _ in 0..500 {
        cx.run_until_parked();
        if panel.update(cx, |_, _, cx| beside.read(cx).entry_names()) == ["nginx", "app.log"] {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panel.update(cx, |panel, window, cx| {
        let row = beside
            .read(cx)
            .rows()
            .iter()
            .find(|row| row.key == "app.log")
            .cloned()
            .expect("the row of app.log");
        // A row outside the selection is dragged alone, and selected.
        beside.update(cx, |beside, cx| {
            assert_eq!(beside.begin_row_drag(&row, cx), 1);
            assert_eq!(beside.selected_names(), ["app.log"]);
        });
        let dragged = DraggedRows {
            source: beside.downgrade(),
            row,
            out: None,
        };
        // A pane does not take its own entries back.
        let own = DraggedRows {
            source: cx.entity().downgrade(),
            row: dragged.row.clone(),
            out: None,
        };
        let takes = panel.takes_drop(cx);
        assert!(takes(&dragged, window, cx));
        assert!(!takes(&own, window, cx));
        panel.on_drop_rows(&own, None, window, cx);
        assert!(!panel.is_busy(cx));
        panel.on_drop_rows(&dragged, None, window, cx);
    });
    panel.wait_for_rows(&["logs", "app.log", "notes.txt", "readme.txt"], cx);
}

/// `initialSelection: renamedPart(entry).length`: a file's extension is left out of what is
/// selected, so typing replaces the name and keeps the kind; a folder's name is selected whole.
#[gpui::test]
fn rename_selects_the_name_without_the_extension(cx: &mut TestAppContext) {
    let panel = local_panel(cx);
    let asked = |name: &str, cx: &mut TestAppContext| {
        panel.update(cx, |panel, window, cx| {
            panel.select(name, cx);
            panel.rename_selected(window, cx);
        });
        cx.run_until_parked();
        panel.update(cx, |panel, window, cx| {
            assert_eq!(
                panel.dialogs.title(),
                Some(format!("Rename {name}").as_str())
            );
            let selection = panel.prompt_selection(cx).expect("the question");
            panel.dialogs.dismiss(window, cx);
            selection
        })
    };
    assert_eq!(asked("notes.txt", cx), ("notes.txt".to_string(), 0..5));
    assert_eq!(asked("logs", cx), ("logs".to_string(), 0..4));
}

/// The part that is selected is counted as the field counts it, also where a name is not
/// ASCII.
#[test]
fn a_prompt_selects_all_of_its_value_or_the_part_asked_for() {
    let options = |initial_selection| PromptOptions {
        initial_value: "übung.txt".into(),
        initial_selection,
        ..PromptOptions::default()
    };
    assert_eq!(options(None).selected(), 0.."übung.txt".len());
    assert_eq!(options(Some("übung".len())).selected(), 0..6);
    assert_eq!(options(Some(99)).selected(), 0.."übung.txt".len());
}

/// `directory = folderUnder(event)?.path ?? currentPath`, for files dragged in from the
/// desktop as for the entries of the other side.
#[gpui::test]
fn files_dropped_on_a_folder_row_go_into_that_folder(cx: &mut TestAppContext) {
    use gpui::{FileDropEvent, VisualTestContext};

    let panel = local_panel(cx);
    let home = panel.update(cx, |panel, _, _| panel.current_path());
    let outside = tempfile::tempdir().unwrap();
    for name in ["dropped.txt", "beside.txt"] {
        std::fs::write(outside.path().join(name), name).unwrap();
    }
    let dragged = |name: &str| ExternalPaths([outside.path().join(name)].into_iter().collect());
    let mut visual = VisualTestContext::from_window(panel.window.into(), cx);
    visual.run_until_parked();
    let bounds = |selector: &'static str, visual: &mut VisualTestContext| {
        visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is drawn"))
    };
    let (logs, notes) = (
        bounds("sftp-row-logs", &mut visual),
        bounds("sftp-row-notes.txt", &mut visual),
    );
    let captions = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        panel
            .window
            .update(visual, |panel, _, _| panel.drop_captions())
            .unwrap()
    };

    // Over a file the drop would go into the folder on show.
    visual.simulate_event(FileDropEvent::Entered {
        position: notes.center(),
        paths: dragged("dropped.txt"),
    });
    assert_eq!(captions(&mut visual).0, format!("Copy into {home}"));
    // Over a folder it would go into that one, and the pane says so.
    visual.simulate_event(FileDropEvent::Pending {
        position: logs.center(),
    });
    assert_eq!(
        captions(&mut visual),
        (
            format!("Copy into {home}/logs"),
            format!("Copy from the other side into {home}/logs")
        )
    );
    visual.simulate_event(FileDropEvent::Pending {
        position: notes.center(),
    });
    assert_eq!(captions(&mut visual).0, format!("Copy into {home}"));
    visual.simulate_event(FileDropEvent::Pending {
        position: logs.center(),
    });
    visual.simulate_event(FileDropEvent::Submit {
        position: logs.center(),
    });
    let arrived = |path: String| {
        let path = std::path::PathBuf::from(path);
        for _ in 0..500 {
            if path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{} did not arrive", path.display());
    };
    arrived(format!("{home}/logs/dropped.txt"));
    assert!(!std::path::Path::new(&format!("{home}/dropped.txt")).exists());
    assert_eq!(captions(&mut visual).0, format!("Copy into {home}"));
    for _ in 0..500 {
        visual.run_until_parked();
        if !panel
            .window
            .update(&mut visual, |panel, _, cx| panel.is_busy(cx))
            .unwrap()
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Dropped beside the folders, a file goes into the folder on show.
    visual.simulate_event(FileDropEvent::Entered {
        position: notes.center(),
        paths: dragged("beside.txt"),
    });
    visual.simulate_event(FileDropEvent::Submit {
        position: notes.center(),
    });
    arrived(format!("{home}/beside.txt"));
    assert!(!std::path::Path::new(&format!("{home}/logs/beside.txt")).exists());
}

/// A drag that leaves the window without a drop leaves no folder marked.
#[gpui::test]
fn a_drag_that_leaves_marks_no_folder(cx: &mut TestAppContext) {
    use gpui::{FileDropEvent, VisualTestContext};

    let panel = local_panel(cx);
    let mut visual = VisualTestContext::from_window(panel.window.into(), cx);
    visual.run_until_parked();
    let logs = visual
        .debug_bounds("sftp-row-logs")
        .expect("the row of logs");
    visual.simulate_event(FileDropEvent::Entered {
        position: logs.center(),
        paths: ExternalPaths(
            [std::path::PathBuf::from("/nowhere/a.txt")]
                .into_iter()
                .collect(),
        ),
    });
    visual.run_until_parked();
    let marked = |visual: &mut VisualTestContext| {
        panel
            .window
            .update(visual, |panel, _, _| {
                panel.drop_folder().map(str::to_string)
            })
            .unwrap()
    };
    assert!(marked(&mut visual).is_some_and(|folder| folder.ends_with("/logs")));
    visual.simulate_event(FileDropEvent::Exited);
    visual.run_until_parked();
    panel
        .window
        .update(&mut visual, |_, _, cx| cx.notify())
        .unwrap();
    visual.run_until_parked();
    assert_eq!(marked(&mut visual), None);
}

/// A saved host is picked in "Show beside": the window connects to it by itself, says why
/// it could not, and tries again on "Reconnect".
#[gpui::test]
fn a_saved_host_is_connected_beside_and_again_when_asked(cx: &mut TestAppContext) {
    use gpui::{Modifiers, VisualTestContext};
    use muxus_core::api::SshConfigResponse;

    use super::super::file_side::tests::Fake;
    use super::super::file_side::{FileSideStatus, SideChoice, file_side_host};

    let panel = local_panel(cx);
    let links = Rc::new(Fake::default());
    let store = panel.update(cx, |panel, _, cx| {
        let store = panel.side_store().clone();
        store.update(cx, |store, _| store.use_links(links.clone()));
        let config = SshConfigResponse {
            path: "/c".into(),
            files: vec!["/c".into()],
            hosts: vec![crate::hosts::test_support::ssh_host("web", None)],
            error: None,
        };
        panel.set_side_hosts(Some(config), Vec::new(), cx);
        store
    });
    // The picker offers the host; taking it shows the second side, which connects.
    let host = panel.update(cx, |panel, window, cx| {
        let choices = panel.side_choices(cx);
        let host = choices
            .hosts
            .iter()
            .flat_map(|group| &group.hosts)
            .find_map(file_side_host)
            .expect("a host to pick");
        assert_eq!(host.label, "web");
        panel.pick_side(SideChoice::Host(Box::new(host.clone())), window, cx);
        assert!(panel.shows_second_side(cx));
        host
    });
    let mut visual = VisualTestContext::from_window(panel.window.into(), cx);
    visual.run_until_parked();
    let side = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        store.read_with(visual, |store, _| store.side().clone())
    };
    let now = side(&mut visual);
    assert_eq!(now.status, FileSideStatus::Connecting);
    assert_eq!(now.status_text(), "Connecting to web…");
    assert_eq!(links.dials.borrow()[0].profile, host.profile);
    // Nothing to press while it connects.
    assert!(visual.debug_bounds("sftp-side-reconnect").is_none());

    links.dials.borrow()[0]
        .answer
        .try_send(Err("no route to host"))
        .unwrap();
    let now = side(&mut visual);
    assert_eq!(now.status, FileSideStatus::Lost);
    assert_eq!(now.status_text(), "no route to host");
    let reconnect = visual
        .debug_bounds("sftp-side-reconnect")
        .expect("Reconnect under the reason");
    visual.simulate_click(reconnect.center(), Modifiers::none());
    assert_eq!(side(&mut visual).status, FileSideStatus::Connecting);
    assert_eq!(links.dials.borrow().len(), 2);
    assert_eq!(links.dials.borrow()[1].profile, host.profile);
    // Hiding the side gives the connection up.
    panel
        .window
        .update(&mut visual, |panel, _, cx| panel.set_second_side(false, cx))
        .unwrap();
    visual.run_until_parked();
    assert!(links.dials.borrow()[1].aborted.get());
}
