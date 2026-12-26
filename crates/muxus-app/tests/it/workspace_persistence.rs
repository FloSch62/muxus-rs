//! The workspace runtime of a window against a sandboxed backend (the cases v0.18.0 added to
//! `tests/unit/client/workspace-persistence.test.ts`): one split saved as a workspace of its
//! own, and the workspace a window restores read ahead of the restore.

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, AppContext, Entity, TestAppContext};
use muxus_app::features::command_buttons::multi_exec::MultiExecState;
use muxus_app::features::workspaces::layout::{WorkspaceSnapshot, window_snapshot};
use muxus_app::features::workspaces::model::split_snapshot;
use muxus_app::features::workspaces::{
    WorkspaceBus, WorkspaceInitialSelection, WorkspaceLayoutHost, Workspaces,
};
use muxus_app::state::tabs::{IdGen, TabsState};
use muxus_app::state::workspace_layout::{PaneDirection, RestoreWorkspaceOptions};
use muxus_core::api::{
    WorkspaceLayoutV1, WorkspaceMultiExecGroup, WorkspaceRecord, WorkspaceSaveRequest,
};
use muxus_core::protocol::{LocalProfile, SessionProfile, SshProfile};
use muxus_session::{Backend, BackendOptions, RuntimeChoice};
use support::{allow_backend_threads, settle, wait_until};

const TIMEOUT: Duration = Duration::from_secs(20);

/// A backend on its own runtime, over an empty data folder and an empty home.
pub struct Sandbox {
    pub backend: Backend,
    pub runtime: tokio::runtime::Runtime,
    _scratch: tempfile::TempDir,
}

pub fn sandbox() -> Sandbox {
    let scratch = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = scratch.path().join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime
        .block_on(Backend::start(options))
        .expect("the backend starts");
    Sandbox {
        backend,
        runtime,
        _scratch: scratch,
    }
}

/// The window of a test: its tabs and its multi-exec groups.
struct Host {
    tabs: RefCell<TabsState>,
    multi: RefCell<MultiExecState>,
}

impl Host {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            tabs: RefCell::new(TabsState::with_pane("pane", IdGen::sequential())),
            multi: RefCell::new(MultiExecState::default()),
        })
    }

    fn tab_ids(&self) -> Vec<String> {
        self.tabs
            .borrow()
            .tabs
            .iter()
            .map(|tab| tab.id.clone())
            .collect()
    }
}

impl WorkspaceLayoutHost for Host {
    fn snapshot(&self, _: &App) -> WorkspaceSnapshot {
        window_snapshot(&self.tabs.borrow(), &self.multi.borrow())
    }

    fn is_blank(&self, _: &App) -> bool {
        self.tabs.borrow().tabs.is_empty()
    }

    fn restore(
        &self,
        layout: &WorkspaceLayoutV1,
        groups: &[WorkspaceMultiExecGroup],
        connect_remote: bool,
        _: &mut App,
    ) {
        self.tabs.borrow_mut().restore(
            &muxus_app::features::workspaces::layout::layout_from_core(layout),
            RestoreWorkspaceOptions { connect_remote },
        );
        self.multi.borrow_mut().set_groups(groups);
    }

    fn active_workspace_changed(&self, _: Option<&str>, _: &str, _: bool, _: &mut App) {}

    fn focus_window(&self, _: &mut App) {}

    fn connect_remote_on_restore(&self, _: &App) -> bool {
        false
    }
}

fn local() -> SessionProfile {
    SessionProfile::Local(LocalProfile::default())
}

fn runtime_of(
    sandbox: &Sandbox,
    host: &Rc<Host>,
    initial: Option<WorkspaceInitialSelection>,
    cx: &mut TestAppContext,
) -> Entity<Workspaces> {
    let backend = sandbox.backend.clone();
    let host: Rc<dyn WorkspaceLayoutHost> = host.clone();
    cx.update(|cx| cx.new(|_| Workspaces::new(backend, &WorkspaceBus::default(), host, initial)))
}

fn started(workspaces: &Entity<Workspaces>, cx: &mut TestAppContext) {
    workspaces.update(cx, |workspaces, cx| workspaces.start(cx));
    wait_until(cx, TIMEOUT, "the window to have its workspace", |cx| {
        workspaces.read_with(cx, |workspaces, _| workspaces.state().ready)
    });
}

/// What a task of the runtime came to.
fn done<T: 'static>(task: gpui::Task<T>, cx: &mut TestAppContext) -> T {
    let result = Rc::new(RefCell::new(None));
    let sink = result.clone();
    cx.foreground_executor()
        .spawn(async move {
            *sink.borrow_mut() = Some(task.await);
        })
        .detach();
    wait_until(cx, TIMEOUT, "the workspace runtime", |_| {
        result.borrow().is_some()
    });
    result.borrow_mut().take().unwrap()
}

#[gpui::test]
fn saves_just_the_requested_split_with_its_sizes_focus_and_input_groups_without_switching_workspaces(
    cx: &mut TestAppContext,
) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    let host = Host::new();
    let (a, b, outside) = {
        let mut tabs = host.tabs.borrow_mut();
        tabs.set_grouped(true);
        let a = tabs.open(local(), "Logs");
        let b = tabs.open(SessionProfile::Ssh(SshProfile::new("build")), "Build");
        tabs.show_beside(&b, PaneDirection::Down, Some(&a), None);
        let root = tabs.root.id().to_owned();
        tabs.resize_split(&root, 0.32);
        let outside = tabs.open(local(), "Other");
        (a, b, outside)
    };
    {
        let mut multi = host.multi.borrow_mut();
        multi.save_group("All", Some(&[a.clone(), b.clone(), outside.clone()]));
        multi.save_group("Other", Some(&[a.clone(), outside.clone()]));
    }
    let workspaces = runtime_of(&sandbox, &host, Some(WorkspaceInitialSelection::Blank), cx);
    started(&workspaces, cx);
    let original = done(
        workspaces.update(cx, |workspaces, cx| workspaces.save_as("Everything", cx)),
        cx,
    )
    .expect("the window is saved");

    let split = split_snapshot(&host.tabs.borrow(), &host.multi.borrow(), &b);
    let saved: WorkspaceRecord = done(
        workspaces.update(cx, |workspaces, cx| {
            workspaces.save_split_as("  Logs and build  ", split, cx)
        }),
        cx,
    )
    .expect("the split is saved");
    assert_eq!(saved.name, "Logs and build");
    let layout = serde_json::to_value(&saved.layout).unwrap();
    let root = &layout["root"];
    assert_eq!(root["type"], "split");
    assert_eq!(root["direction"], "vertical");
    assert_eq!(root["ratio"], 0.32);
    assert_eq!(root["children"][0]["tabs"][0]["id"], a.as_str());
    assert_eq!(root["children"][1]["tabs"][0]["id"], b.as_str());
    let pane_of_b = host
        .tabs
        .borrow()
        .tabs
        .iter()
        .find(|tab| tab.id == b)
        .map(|tab| tab.pane_id.clone())
        .unwrap();
    assert_eq!(layout["activePaneId"], pane_of_b.as_str());
    let focus: Vec<&str> = layout["groupFocus"]
        .as_array()
        .expect("the split's row of tabs")
        .iter()
        .filter_map(|item| item["tabId"].as_str())
        .collect();
    assert_eq!(focus, [a.as_str(), b.as_str()]);
    assert_eq!(saved.multi_exec_groups.len(), 1);
    assert_eq!(saved.multi_exec_groups[0].name, "All");
    assert_eq!(saved.multi_exec_groups[0].tab_ids, [a.clone(), b.clone()]);

    // The window keeps the workspace it shows, and lists the copy first.
    workspaces.read_with(cx, |workspaces, _| {
        let state = workspaces.state();
        assert_eq!(state.active_id.as_deref(), Some(original.id.as_str()));
        assert_eq!(state.active_name, "Everything");
        assert_eq!(state.workspaces[0].id, saved.id);
        assert!(!state.busy);
    });
    assert_eq!(
        host.tabs.borrow().active_id.as_deref(),
        Some(outside.as_str())
    );
    assert_eq!(host.tab_ids().len(), 3);

    // A tab that is in no split has none to save, and nothing is written.
    let gone = split_snapshot(&host.tabs.borrow(), &host.multi.borrow(), &outside);
    let error = done(
        workspaces.update(cx, |workspaces, cx| {
            workspaces.save_split_as("Missing", gone, cx)
        }),
        cx,
    )
    .expect_err("a split that is gone is not saved");
    assert_eq!(error, "This split is no longer available.");
    let stored = sandbox
        .runtime
        .block_on(sandbox.backend.workspaces())
        .unwrap();
    assert_eq!(stored.len(), 2);
    workspaces.update(cx, |workspaces, cx| workspaces.stop(cx));
}

/// A startup workspace of one local shell, and its id.
fn startup_workspace(sandbox: &Sandbox, titles: &[&str]) -> WorkspaceRecord {
    let mut tabs = TabsState::with_pane("pane", IdGen::sequential());
    for title in titles {
        tabs.open(local(), *title);
    }
    let snapshot = window_snapshot(&tabs, &MultiExecState::default());
    let existing = sandbox
        .runtime
        .block_on(sandbox.backend.startup_workspace())
        .unwrap();
    let saved = sandbox
        .runtime
        .block_on(sandbox.backend.save_workspace(WorkspaceSaveRequest {
            id: existing.map(|workspace| workspace.id),
            name: "Startup".into(),
            layout: snapshot.layout,
            overwrite_locked: false,
            create_if_missing: false,
            allocate_default_name: false,
            multi_exec_groups: Vec::new(),
        }))
        .expect("the workspace is saved");
    sandbox
        .runtime
        .block_on(sandbox.backend.set_startup_workspace(Some(&saved.id)))
        .expect("the startup workspace is set");
    saved
}

#[gpui::test]
fn restores_what_was_read_ahead_of_the_restore_once(cx: &mut TestAppContext) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    let startup = startup_workspace(&sandbox, &["Shell"]);

    let host = Host::new();
    let workspaces = runtime_of(&sandbox, &host, None, cx);
    workspaces.update(cx, |workspaces, cx| workspaces.preload_startup(cx));
    settle(cx, Duration::from_millis(300));
    assert!(
        host.tab_ids().is_empty(),
        "nothing is restored before the start"
    );
    // Another window saves the workspace again: the window still restores what it read.
    startup_workspace(&sandbox, &["Shell", "Second shell"]);
    started(&workspaces, cx);
    assert_eq!(host.tab_ids().len(), 1);
    workspaces.read_with(cx, |workspaces, _| {
        assert_eq!(
            workspaces.state().active_id.as_deref(),
            Some(startup.id.as_str())
        );
        assert_eq!(workspaces.state().error, None);
    });
    workspaces.update(cx, |workspaces, cx| workspaces.stop(cx));

    // What was read is used for one restore only: the next window reads for itself.
    let next = Host::new();
    let workspaces = runtime_of(&sandbox, &next, None, cx);
    started(&workspaces, cx);
    workspaces.update(cx, |workspaces, cx| workspaces.stop(cx));
    assert_eq!(next.tab_ids().len(), 2);
}

#[gpui::test]
fn reads_again_after_what_was_read_ahead_was_dropped(cx: &mut TestAppContext) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    startup_workspace(&sandbox, &["Shell"]);

    let host = Host::new();
    let workspaces = runtime_of(&sandbox, &host, None, cx);
    workspaces.update(cx, |workspaces, cx| workspaces.preload_startup(cx));
    settle(cx, Duration::from_millis(300));
    // The restore had to wait for the user, and another window saved the workspace meanwhile.
    startup_workspace(&sandbox, &["Shell", "Second shell"]);
    workspaces.update(cx, |workspaces, _| workspaces.drop_preloaded());
    started(&workspaces, cx);
    assert_eq!(host.tab_ids().len(), 2);
    workspaces.update(cx, |workspaces, cx| workspaces.stop(cx));
}

#[gpui::test]
fn reads_nothing_ahead_for_a_window_that_writes_a_new_workspace(cx: &mut TestAppContext) {
    let sandbox = sandbox();
    allow_backend_threads(cx);
    startup_workspace(&sandbox, &["Shell"]);

    let host = Host::new();
    let workspaces = runtime_of(
        &sandbox,
        &host,
        Some(WorkspaceInitialSelection::New {
            id: "new-workspace".into(),
            name: "  Night shift ".into(),
        }),
        cx,
    );
    workspaces.update(cx, |workspaces, cx| workspaces.preload_startup(cx));
    started(&workspaces, cx);
    assert!(host.tab_ids().is_empty(), "a new workspace starts empty");
    workspaces.read_with(cx, |workspaces, _| {
        assert_eq!(workspaces.state().active_name, "Night shift");
        assert_eq!(workspaces.state().workspaces.len(), 2);
    });
    workspaces.update(cx, |workspaces, cx| workspaces.stop(cx));
}
