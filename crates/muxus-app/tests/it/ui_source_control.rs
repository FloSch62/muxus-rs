//! Source control in a headless window, on a scratch repository of this computer: the hub
//! reads git for the session in front, what the panel's buttons ask for is done to the
//! repository, and a comparison is a tab of the session's editor.

#![cfg(unix)]

use crate::support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle, point, px};
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::source_control;
use muxus_app::features::source_control::activity::repository_key;
use muxus_app::features::source_control::diff_view::{
    DiffMode, GitDiffEvent, GitDiffState, GitDiffTab, git_diff_tab,
};
use muxus_app::features::source_control::hub::{HubInput, SourceControlEvent, SourceControlHub};
use muxus_app::features::source_control::menus::{Command, CommitOptions};
use muxus_app::features::source_control::model::{
    DiffTab, ScopeTab, SourceControlScope, diff_tab_path, parse_diff_tab_path, working_diff,
};
use muxus_app::features::source_control::panel::{SourceControlPanel, source_control_panel};
use muxus_app::model::local_profile;
use muxus_app::state::tabs::TabStatus;
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitPaths, GitRepository, SourceControlAction,
    SourceControlStatusResponse, SourceControlTarget,
};
use muxus_session::{Backend, BackendOptions, RuntimeChoice};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
};
use support::{allow_backend_threads, init_ui, settle, wait_until};

fn has_git() -> bool {
    Process::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// What keeps the machine's own git settings out of a run.
fn git_settings(home: &Path) -> Vec<(String, String)> {
    vec![
        ("HOME".into(), home.to_string_lossy().into_owned()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
    ]
}

fn git(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let output = Process::new("git")
        .args(args)
        .current_dir(cwd)
        .envs(git_settings(home))
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A sandboxed backend and a scratch repository: one commit, `deploy.sh` changed since and
/// `notes.txt` not tracked.
struct World {
    backend: Backend,
    home: PathBuf,
    repo: PathBuf,
    _runtime: tokio::runtime::Runtime,
    _scratch: tempfile::TempDir,
}

impl World {
    fn start() -> Option<Self> {
        if !has_git() {
            return None;
        }
        let scratch = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let home = scratch.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
        options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
        if let Some(environment) = &mut options.local_environment {
            for (name, value) in git_settings(&home) {
                environment.vars.insert(name, value);
            }
        }
        let backend = runtime
            .block_on(Backend::start(options))
            .expect("the backend starts");
        let parent = std::fs::canonicalize(scratch.path()).unwrap();
        let repo = parent.join("work").join("edge");
        std::fs::create_dir_all(&repo).unwrap();
        git(&home, &repo, &["init", "-q", "-b", "main"]);
        git(&home, &repo, &["config", "user.email", "test@example.com"]);
        git(&home, &repo, &["config", "user.name", "Test"]);
        std::fs::write(repo.join("deploy.sh"), "#!/bin/sh\necho deploy\n").unwrap();
        git(&home, &repo, &["add", "."]);
        git(&home, &repo, &["commit", "-qm", "first"]);
        std::fs::write(repo.join("deploy.sh"), "#!/bin/sh\necho deploy now\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "later\n").unwrap();
        Some(Self {
            backend,
            home,
            repo,
            _runtime: runtime,
            _scratch: scratch,
        })
    }

    fn root(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.home, &self.repo, args)
    }

    /// The name an editor gives the comparison of a change of the repository.
    fn comparison(&self, change: &GitFileChange) -> String {
        diff_tab_path(&DiffTab {
            target: SourceControlTarget::Local,
            root: self.root(),
            request: working_diff(change),
        })
    }
}

/// The window: its hub and the sidebar's panel.
struct Scene {
    hub: Entity<SourceControlHub>,
    panel: Entity<SourceControlPanel>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.panel.clone())
    }
}

fn draw<V: 'static>(window: WindowHandle<V>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
        .unwrap();
}

fn scope(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<SourceControlScope> {
    window
        .update(cx, |scene, _, cx| {
            let hub = scene.hub.read(cx);
            hub.scope_view(hub.followed()).scope
        })
        .unwrap()
}

/// The repository as the hub last read it.
fn repository(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<GitRepository> {
    window
        .update(cx, |scene, _, cx| {
            let hub = scene.hub.read(cx);
            let scope = hub.scope_view(hub.followed()).scope?;
            match hub.reading(&scope)?.data.clone()? {
                SourceControlStatusResponse::Ok {
                    mut repositories, ..
                } if repositories.len() == 1 => Some(repositories.remove(0)),
                _ => None,
            }
        })
        .unwrap()
}

fn areas(repository: &GitRepository) -> Vec<(GitChangeArea, String)> {
    let mut areas: Vec<(GitChangeArea, String)> = repository
        .changes
        .iter()
        .map(|change| (change.area, change.path.clone()))
        .collect();
    areas.sort_by(|a, b| a.1.cmp(&b.1));
    areas
}

fn run(window: WindowHandle<Scene>, command: Command, cx: &mut TestAppContext) {
    window
        .update(cx, |scene, window, cx| {
            scene
                .panel
                .update(cx, |panel, cx| panel.run(command, window, cx))
        })
        .unwrap();
}

const WAIT: Duration = Duration::from_secs(30);

/// The panel of a local session: git is read for the folder its terminal is in, the rail's
/// count follows, and staging, committing, a push that fails and its dismissal go through
/// the commands the rows and buttons give.
#[gpui::test]
fn the_panel_reads_a_repository_and_acts_on_it(cx: &mut TestAppContext) {
    let Some(world) = World::start() else {
        return;
    };
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&world.backend, cx);
    });
    let events = Rc::new(RefCell::new(Vec::new()));
    let (backend, root, log) = (world.backend.clone(), world.root(), events.clone());
    let cwd = root.clone();
    let window = cx.add_window(move |_, cx| {
        let hub = cx.new(|_| SourceControlHub::new(backend));
        cx.subscribe(&hub, move |_, _, event: &SourceControlEvent, _| {
            log.borrow_mut().push(event.clone())
        })
        .detach();
        hub.update(cx, |hub, cx| {
            hub.sync(
                HubInput {
                    tabs: vec![ScopeTab {
                        id: "tab-1".into(),
                        profile: Some(local_profile()),
                        conn_id: None,
                        status: TabStatus::Connected,
                        terminal_cwd: Some(cwd),
                        browsed: None,
                        label: "bash".into(),
                    }],
                    active_tab: Some("tab-1".into()),
                    // Read when asked, and after each action.
                    refresh_seconds: 0.,
                    ..Default::default()
                },
                cx,
            )
        });
        let panel = source_control_panel(hub.clone(), cx);
        panel.update(cx, |panel, cx| panel.set_shown(true, cx));
        Scene { hub, panel }
    });
    wait_until(cx, WAIT, "git to be read", |cx| {
        repository(window, cx).is_some()
    });
    draw(window, cx);
    let scope = scope(window, cx).expect("the local session is followed");
    assert_eq!(
        (scope.key.as_str(), scope.tab_id.as_str()),
        ("local", "tab-1")
    );
    let read = repository(window, cx).unwrap();
    assert_eq!(read.root, root);
    assert_eq!(read.head.branch.as_deref(), Some("main"));
    assert_eq!(
        areas(&read),
        [
            (GitChangeArea::Unstaged, "deploy.sh".to_owned()),
            (GitChangeArea::Untracked, "notes.txt".to_owned()),
        ]
    );
    // The rail's badge.
    wait_until(cx, WAIT, "the count of changed files", |cx| {
        window
            .update(cx, |scene, _, cx| scene.hub.read(cx).count())
            .unwrap()
            == 2
    });

    // The "+" of a row.
    run(
        window,
        Command::Act {
            root: root.clone(),
            action: SourceControlAction::Stage {
                paths: GitPaths::list(["deploy.sh"]),
            },
        },
        cx,
    );
    wait_until(cx, WAIT, "the change to be staged", |cx| {
        repository(window, cx).is_some_and(|repository| {
            areas(&repository).contains(&(GitChangeArea::Staged, "deploy.sh".to_owned()))
        })
    });
    assert_eq!(
        world.git(&["diff", "--cached", "--name-only"]).trim(),
        "deploy.sh"
    );

    // Commit with nothing written asks for a message and commits nothing.
    let commit = Command::Commit {
        root: root.clone(),
        options: CommitOptions::default(),
    };
    run(window, commit.clone(), cx);
    settle(cx, Duration::from_millis(200));
    assert_eq!(world.git(&["log", "--format=%s"]).trim(), "first");
    // With one, the staged change is committed and the box is empty again.
    let key = repository_key(&scope.key, &root);
    window
        .update(cx, |scene, _, cx| {
            scene
                .hub
                .update(cx, |hub, cx| hub.set_message(&key, "Deploy now", cx))
        })
        .unwrap();
    run(window, commit, cx);
    wait_until(cx, WAIT, "the commit", |cx| {
        repository(window, cx).is_some_and(|repository| {
            areas(&repository) == [(GitChangeArea::Untracked, "notes.txt".to_owned())]
        })
    });
    assert_eq!(
        world.git(&["log", "-1", "--format=%s"]).trim(),
        "Deploy now"
    );
    wait_until(cx, WAIT, "the message to be cleared", |cx| {
        window
            .update(cx, |scene, _, cx| {
                scene.hub.read(cx).activity().message(&key).is_empty()
            })
            .unwrap()
    });
    draw(window, cx);

    // A push with nowhere to push to fails: what git said stays until it is dismissed.
    run(
        window,
        Command::Act {
            root: root.clone(),
            action: SourceControlAction::Push { remote: None },
        },
        cx,
    );
    let failure = |cx: &mut TestAppContext| {
        window
            .update(cx, |scene, _, cx| {
                scene.hub.read(cx).activity().failure(&key).cloned()
            })
            .unwrap()
    };
    wait_until(cx, WAIT, "the push to fail", |cx| failure(cx).is_some());
    draw(window, cx);
    run(window, Command::Dismiss { key: key.clone() }, cx);
    assert!(failure(cx).is_none());

    // A click on a change opens its comparison in a tab the next one takes over; "Open
    // file" opens the file itself.
    let change = GitFileChange::new(
        "notes.txt",
        GitChangeArea::Untracked,
        GitChangeKind::Untracked,
    );
    run(
        window,
        Command::OpenDiff {
            root: root.clone(),
            request: working_diff(&change),
            keep: false,
        },
        cx,
    );
    run(
        window,
        Command::OpenFile {
            root: root.clone(),
            path: "notes.txt".into(),
        },
        cx,
    );
    cx.run_until_parked();
    assert_eq!(
        *events.borrow(),
        [
            SourceControlEvent::OpenEditor {
                tab_id: "tab-1".into(),
                path: world.comparison(&change),
                preview: true,
            },
            SourceControlEvent::OpenEditor {
                tab_id: "tab-1".into(),
                path: format!("{root}/notes.txt"),
                preview: false,
            },
        ]
    );
}

/// A comparison reads its two versions from the repository, reads the working tree again
/// when asked, says why a file cannot be shown as text, and asks its editor for the file and
/// to be closed.
#[gpui::test]
fn a_comparison_reads_both_versions_of_a_change(cx: &mut TestAppContext) {
    let Some(world) = World::start() else {
        return;
    };
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&world.backend, cx);
    });
    let root = world.root();
    let change = GitFileChange::new(
        "deploy.sh",
        GitChangeArea::Unstaged,
        GitChangeKind::Modified,
    );
    assert!(
        cx.update(|cx| git_diff_tab("/etc/hosts", world.backend.clone(), cx))
            .is_none()
    );
    let tab = cx
        .update(|cx| git_diff_tab(&world.comparison(&change), world.backend.clone(), cx))
        .expect("a comparison's path");
    assert_eq!(
        tab.read_with(cx, |tab, _| tab.state()),
        GitDiffState::Reading
    );
    wait_until(cx, WAIT, "both versions", |cx| {
        tab.read_with(cx, |tab, _| tab.state()) == GitDiffState::Compared
    });
    assert_eq!(
        tab.read_with(cx, |tab, _| tab.title().to_owned()),
        "deploy.sh (working tree)"
    );
    let rows = |cx: &mut TestAppContext| {
        tab.read_with(cx, |tab, cx| {
            tab.view()
                .and_then(|view| view.read(cx).row_count(DiffMode::Inline))
        })
    };
    wait_until(cx, WAIT, "the rows", |cx| rows(cx).is_some());
    // "#!/bin/sh", the line taken out, the line put in, and the empty last line.
    assert_eq!(rows(cx), Some(4));

    // The file changes under the view: the working tree is read again.
    std::fs::write(
        world.repo.join("deploy.sh"),
        "#!/bin/sh\necho deploy now\necho done\n",
    )
    .unwrap();
    tab.update(cx, |tab, cx| tab.refresh(cx));
    wait_until(cx, WAIT, "the changed file to be read again", |cx| {
        rows(cx) == Some(5)
    });

    // The layout picked in one comparison is every comparison's.
    let other = cx
        .update(|cx| git_diff_tab(&world.comparison(&change), world.backend.clone(), cx))
        .unwrap();
    tab.update(cx, |tab, cx| tab.pick_layout(true, cx));
    cx.run_until_parked();
    assert!(other.read_with(cx, |tab, _| tab.inline()));
    let later = cx
        .update(|cx| git_diff_tab(&world.comparison(&change), world.backend.clone(), cx))
        .unwrap();
    assert!(later.read_with(cx, |tab, _| tab.inline()));
    // Another session's editor keeps its own.
    let elsewhere = cx.update(|cx| {
        let tab = parse_diff_tab_path(&world.comparison(&change)).unwrap();
        let backend = world.backend.clone();
        cx.new(|cx| GitDiffTab::new(tab, backend, cx).in_editor("tab-2", cx))
    });
    assert!(!elsewhere.read_with(cx, |tab, _| tab.inline()));
    tab.update(cx, |tab, cx| tab.pick_layout(false, cx));
    cx.run_until_parked();
    assert!(!other.read_with(cx, |tab, _| tab.inline()));

    // What the heading's buttons ask of the editor.
    let events = Rc::new(RefCell::new(Vec::new()));
    let log = events.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&tab, move |_, event: &GitDiffEvent, _| {
            log.borrow_mut().push(event.clone())
        })
    });
    tab.update(cx, |tab, cx| {
        tab.open_file(cx);
        tab.close(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        *events.borrow(),
        [
            GitDiffEvent::OpenFile {
                path: format!("{root}/deploy.sh")
            },
            GitDiffEvent::Close,
        ]
    );

    // A file that is no text is not compared.
    std::fs::write(world.repo.join("logo.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
    let binary = GitFileChange::new(
        "logo.bin",
        GitChangeArea::Untracked,
        GitChangeKind::Untracked,
    );
    let tab = cx
        .update(|cx| git_diff_tab(&world.comparison(&binary), world.backend.clone(), cx))
        .unwrap();
    wait_until(cx, WAIT, "the binary file to be read", |cx| {
        tab.read_with(cx, |tab, _| tab.state()) != GitDiffState::Reading
    });
    assert_eq!(
        tab.read_with(cx, |tab, _| tab.state()),
        GitDiffState::Unreadable(vec!["logo.bin · Working tree is a binary file.".into()])
    );
}

/// The editor of a session with a comparison among its tabs.
struct EditorScene {
    editor: Entity<RemoteEditorWorkspace>,
}

impl Render for EditorScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.editor.clone())
    }
}

/// The editor shows a comparison's path as a comparison, not as a file: nothing is read as
/// text, the heading's "Open file" opens the changed file beside it, and "Close comparison"
/// closes the tab.
#[gpui::test]
fn the_editor_shows_a_comparison_as_one_of_its_tabs(cx: &mut TestAppContext) {
    let Some(world) = World::start() else {
        return;
    };
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&world.backend, cx);
        source_control::init(world.backend.clone(), cx);
    });
    let root = world.root();
    let change = GitFileChange::new(
        "deploy.sh",
        GitChangeArea::Unstaged,
        GitChangeKind::Modified,
    );
    let path = world.comparison(&change);
    let events = Rc::new(RefCell::new(Vec::new()));
    let (log, open) = (events.clone(), path.clone());
    let window = cx.add_window(move |window, cx| {
        let mut options = RemoteEditorOptions::new("tab-1", EditorSource::Local);
        options.paths = vec![open.clone()];
        options.active_path = Some(open);
        options.active = true;
        let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
        cx.subscribe(&editor, move |_, _, event: &RemoteEditorEvent, _| {
            log.borrow_mut().push(event.clone())
        })
        .detach();
        EditorScene { editor }
    });
    settle(cx, Duration::from_millis(300));
    draw(window, cx);
    let (paths, text) = window
        .update(cx, |scene, _, cx| {
            let editor = scene.editor.read(cx);
            (editor.paths().to_vec(), editor.front_text(cx))
        })
        .unwrap();
    assert_eq!(paths, std::slice::from_ref(&path));
    assert_eq!(text, None);
    assert!(events.borrow().is_empty());

    // The heading's buttons stand at its right end: the file, then the cross.
    let width = window
        .update(cx, |_, window, _| window.viewport_size().width)
        .unwrap();
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    // The heading is 38px high under the strip of tabs.
    let heading = px(55.);
    visual.simulate_click(point(width - px(56.), heading), Modifiers::none());
    visual.run_until_parked();
    assert_eq!(
        *events.borrow(),
        [RemoteEditorEvent::Open(format!("{root}/deploy.sh"))]
    );
    visual.simulate_click(point(width - px(24.), heading), Modifiers::none());
    wait_until(cx, WAIT, "the comparison to close", |_| {
        events
            .borrow()
            .contains(&RemoteEditorEvent::Close(path.clone()))
    });
}
