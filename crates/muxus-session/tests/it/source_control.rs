//! Source control through the backend: the repositories of this computer, read with its own
//! sh, and those of a host, read over an exec channel of the live connection (the in-process
//! test sshd runs each exec with the local `sh`). Every repository is a scratch one.

#![cfg(unix)]

use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command;

use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_core::source_control::{
    GitChangeArea, GitFileVersion, GitPaths, GitRepository, SourceControlAction,
    SourceControlActionResponse, SourceControlFileResponse, SourceControlStatusResponse,
    SourceControlTarget,
};
use muxus_session::{Backend, SessionEvent, SessionHandle};
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::testing::server::{ServerSpec, start as start_sshd};
use serde_json::json;
use support::{body, next_event};

fn has_git() -> bool {
    Command::new("git")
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
    let output = Command::new("git")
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

/// A repository with one commit, one staged change and one untracked file.
fn repository(home: &Path, parent: &Path) -> PathBuf {
    let parent = std::fs::canonicalize(parent).expect("real path");
    let repo = parent.join("work").join("edge");
    std::fs::create_dir_all(&repo).expect("folder");
    git(home, &repo, &["init", "-q", "-b", "main"]);
    git(home, &repo, &["config", "user.email", "test@example.com"]);
    git(home, &repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join("deploy.sh"), "#!/bin/sh\necho deploy\n").expect("written");
    std::fs::write(repo.join("README.md"), "# edge\n").expect("written");
    git(home, &repo, &["add", "."]);
    git(home, &repo, &["commit", "-qm", "first"]);
    std::fs::write(repo.join("deploy.sh"), "#!/bin/sh\necho deploy now\n").expect("written");
    git(home, &repo, &["add", "deploy.sh"]);
    std::fs::write(repo.join("notes.txt"), "later\n").expect("written");
    repo
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn one_repository(status: SourceControlStatusResponse) -> GitRepository {
    match status {
        SourceControlStatusResponse::Ok {
            mut repositories, ..
        } => {
            assert_eq!(repositories.len(), 1);
            repositories.remove(0)
        }
        other => panic!("unexpected status {other:?}"),
    }
}

fn after(result: &SourceControlActionResponse) -> GitRepository {
    one_repository(result.status.clone().expect("a status after the action"))
}

fn areas(repository: &GitRepository) -> Vec<(GitChangeArea, &str)> {
    let mut areas: Vec<(GitChangeArea, &str)> = repository
        .changes
        .iter()
        .map(|change| (change.area, change.path.as_str()))
        .collect();
    areas.sort_by(|a, b| a.1.cmp(b.1));
    areas
}

/// What the view does, in order, on the repository at `root` of `target`.
async fn reads_and_acts(backend: &Backend, target: SourceControlTarget, root: &Path) {
    let folders = vec![text(&root.join("..")), text(root)];
    let repository = one_repository(
        backend
            .source_control_status(target.clone(), folders.clone(), false)
            .await
            .expect("status"),
    );
    assert_eq!(repository.root, text(root));
    assert_eq!(repository.folders, folders);
    assert_eq!(repository.head.branch.as_deref(), Some("main"));
    assert_eq!(
        areas(&repository),
        [
            (GitChangeArea::Staged, "deploy.sh"),
            (GitChangeArea::Untracked, "notes.txt"),
        ]
    );
    let staged = &repository.changes[0];
    assert_eq!((staged.additions, staged.deletions), (Some(1), Some(1)));
    assert_eq!(repository.commits.len(), 1);

    // The count on the rail reads the same changes and nothing else.
    let counted = one_repository(
        backend
            .source_control_status(target.clone(), folders.clone(), true)
            .await
            .expect("status"),
    );
    assert_eq!(areas(&counted), areas(&repository));
    assert!(counted.commits.is_empty());

    let read = |path: &str, version: GitFileVersion| {
        backend.source_control_file(target.clone(), text(root), path.to_string(), version)
    };
    assert_eq!(
        read("deploy.sh", GitFileVersion::head()).await,
        Ok(SourceControlFileResponse::Ok {
            text: "#!/bin/sh\necho deploy\n".into()
        })
    );
    assert_eq!(
        read("deploy.sh", GitFileVersion::index()).await,
        Ok(SourceControlFileResponse::Ok {
            text: "#!/bin/sh\necho deploy now\n".into()
        })
    );
    assert_eq!(
        read("notes.txt", GitFileVersion::Worktree).await,
        Ok(SourceControlFileResponse::Ok {
            text: "later\n".into()
        })
    );
    assert_eq!(
        read("notes.txt", GitFileVersion::head()).await,
        Ok(SourceControlFileResponse::Missing)
    );

    let act = |action: SourceControlAction| {
        backend.source_control_action(target.clone(), text(root), action, folders.clone())
    };
    let staged = act(SourceControlAction::Stage {
        paths: GitPaths::list(["notes.txt"]),
    })
    .await
    .expect("staged");
    assert!(staged.ok, "{}", staged.output);
    assert_eq!(
        areas(&after(&staged)),
        [
            (GitChangeArea::Staged, "deploy.sh"),
            (GitChangeArea::Staged, "notes.txt"),
        ]
    );
    let unstaged = act(SourceControlAction::Unstage {
        paths: GitPaths::list(["notes.txt"]),
    })
    .await
    .expect("unstaged");
    assert_eq!(
        areas(&after(&unstaged)),
        [
            (GitChangeArea::Staged, "deploy.sh"),
            (GitChangeArea::Untracked, "notes.txt"),
        ]
    );
    let committed = act(SourceControlAction::commit("Deploy now\n\nIt's \"time\"."))
        .await
        .expect("committed");
    assert!(committed.ok, "{}", committed.output);
    let now = after(&committed);
    assert_eq!(areas(&now), [(GitChangeArea::Untracked, "notes.txt")]);
    assert_eq!(now.commits[0].subject, "Deploy now");

    let commit = backend
        .source_control_commit(target.clone(), text(root), now.commits[0].hash.clone())
        .await
        .expect("commit");
    assert_eq!(commit.message, "Deploy now\n\nIt's \"time\".");
    assert_eq!(commit.parent.as_deref(), Some(now.commits[1].hash.as_str()));
    assert_eq!(commit.files.len(), 1);
    assert_eq!(commit.files[0].path, "deploy.sh");

    let discarded = act(SourceControlAction::Discard {
        tracked: GitPaths::list(Vec::<String>::new()),
        untracked: GitPaths::list(["notes.txt"]),
    })
    .await
    .expect("discarded");
    assert!(discarded.ok, "{}", discarded.output);
    assert!(after(&discarded).changes.is_empty());
    // A push with nowhere to go fails with git's own words, and the folders are read all the same.
    let pushed = act(SourceControlAction::Push { remote: None })
        .await
        .expect("ran");
    assert!(!pushed.ok);
    assert!(!pushed.output.is_empty());
    assert!(after(&pushed).changes.is_empty());
}

#[tokio::test]
async fn reads_and_acts_on_a_repository_of_this_computer() {
    if !has_git() {
        return;
    }
    let sandbox = support::start_with(|options| {
        if let Some(environment) = &mut options.local_environment {
            environment
                .vars
                .insert("GIT_CONFIG_GLOBAL".into(), "/dev/null".into());
            environment
                .vars
                .insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
        }
    })
    .await;
    let root = repository(&sandbox.home(), sandbox.dir.path());
    reads_and_acts(&sandbox.backend, SourceControlTarget::Local, &root).await;
    sandbox.stop().await;
}

#[tokio::test]
async fn refuses_what_the_routes_refused() {
    let sandbox = support::start().await;
    let backend = &sandbox.backend;
    let local = SourceControlTarget::Local;
    let refused = |error: muxus_session::ApiError| {
        assert_eq!(
            (error.status, error.message.as_str()),
            (400, "invalid source control request")
        );
    };
    refused(
        backend
            .source_control_status(local.clone(), vec!["/a\n/b".into()], false)
            .await
            .expect_err("a line break"),
    );
    refused(
        backend
            .source_control_status(SourceControlTarget::ssh(""), vec![], false)
            .await
            .expect_err("no connection"),
    );
    refused(
        backend
            .source_control_file(
                local.clone(),
                "/srv/app".into(),
                "--output=x".into(),
                GitFileVersion::Worktree,
            )
            .await
            .expect_err("an option"),
    );
    refused(
        backend
            .source_control_file(
                local.clone(),
                "/srv/app".into(),
                "a.txt".into(),
                GitFileVersion::rev("x".repeat(81)),
            )
            .await
            .expect_err("a long revision"),
    );
    refused(
        backend
            .source_control_commit(local.clone(), "/srv/app".into(), "HEAD".into())
            .await
            .expect_err("no hash"),
    );
    refused(
        backend
            .source_control_action(
                local.clone(),
                String::new(),
                SourceControlAction::Fetch,
                vec![],
            )
            .await
            .expect_err("no root"),
    );
    // What the schema lets through, the service still checks before a shell sees it.
    let revision = backend
        .source_control_file(
            local.clone(),
            "/srv/app".into(),
            "a.txt".into(),
            GitFileVersion::rev("HEAD~1"),
        )
        .await
        .expect_err("a revision of its own");
    assert_eq!(
        (revision.status, revision.message.as_str()),
        (400, "invalid revision")
    );
    let remote = backend
        .source_control_action(
            local,
            "/srv/app".into(),
            SourceControlAction::Push {
                remote: Some("-x".into()),
            },
            vec![],
        )
        .await
        .expect_err("an option for a remote");
    assert_eq!(
        (remote.status, remote.message.as_str()),
        (400, "invalid remote")
    );
    let gone = backend
        .source_control_status(
            SourceControlTarget::ssh("nobody"),
            vec!["/srv".into()],
            false,
        )
        .await
        .expect_err("no such connection");
    assert_eq!(
        (gone.status, gone.message.as_str()),
        (404, "connection not found")
    );
    // No folder asks nobody anything.
    assert_eq!(
        backend
            .source_control_status(SourceControlTarget::ssh("nobody"), vec![], false)
            .await,
        Ok(SourceControlStatusResponse::empty())
    );
    sandbox.stop().await;
}

fn password() -> AuthPromptResponse {
    AuthPromptResponse {
        answers: vec!["pw".into()],
        remember_password: None,
        skipped: None,
    }
}

/// Dial `lab`, trusting its key and signing in with `pw`; the dial and the connection id.
async fn connected(backend: &Backend) -> (SessionHandle, String) {
    let dial = backend.open_session(body(
        json!({ "op": "dial", "profile": { "kind": "ssh", "target": "lab" } }),
    ));
    loop {
        match next_event(&dial).await {
            SessionEvent::Message(TerminalServerMessage::HostKey(_)) => {
                dial.send(TerminalClientMessage::HostKeyResponse { accept: true })
            }
            SessionEvent::Message(TerminalServerMessage::AuthPrompt(_)) => {
                dial.send(TerminalClientMessage::AuthResponse(password()))
            }
            SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => {
                return (dial, conn_id);
            }
            SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                panic!("the dial failed: {message:?}")
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn reads_and_acts_on_a_repository_over_a_live_ssh_connection() {
    if !has_git() {
        return;
    }
    let scratch = tempfile::tempdir().expect("scratch folder");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let root = repository(&home, scratch.path());

    let mut spec = ServerSpec::new()
        .password("pw")
        .methods(&[russh::MethodKind::Password]);
    spec.exec_shell = true;
    spec.exec_env = git_settings(&home);
    let server = start_sshd(spec).await;
    let sandbox = support::start().await;
    sandbox.write_ssh_config(&[
        "Host lab",
        "  HostName 127.0.0.1",
        "  User tester",
        &format!("  Port {}", server.port()),
    ]);
    let backend = &sandbox.backend;
    let (_dial, conn_id) = connected(backend).await;
    let target = SourceControlTarget::ssh(conn_id.clone());

    // A host whose shell never ran a command is left alone, and nothing was asked of it.
    assert_eq!(
        backend
            .source_control_status(target.clone(), vec![text(&root)], false)
            .await,
        Ok(SourceControlStatusResponse::Unsupported {
            message: "The host runs no shell commands for Muxus.".into(),
        })
    );
    assert!(server.log.lock().unwrap().execs.is_empty());
    {
        let lease = backend
            .connections()
            .acquire(&conn_id, ConnectionLeaseOwner::Terminal)
            .expect("the connection is live");
        lease.connection().note_ran_command();
        lease.release();
    }

    reads_and_acts(backend, target, &root).await;

    // Every script went to `sh -s`, and no lease of source control is left on the connection.
    let execs = server.log.lock().unwrap().execs.clone();
    assert!(!execs.is_empty());
    assert!(execs.iter().all(|command| command == "sh -s"), "{execs:?}");
    assert_eq!(
        backend
            .connections()
            .lease_count(&conn_id, Some(&[ConnectionLeaseOwner::SourceControl])),
        0
    );
    sandbox.stop().await;
}
