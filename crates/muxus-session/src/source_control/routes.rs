//! The source control routes (`server/src/routes/source-control.ts`), as [`Backend`] methods:
//! the repositories of the folders open in a window's sessions, a file in one of their
//! versions, what a commit changed, and the actions the view takes: staging, discarding,
//! committing, pushing and pulling, stashing.
//!
//! | TypeScript route | Method |
//! |---|---|
//! | `POST /api/source-control/status` | [`Backend::source_control_status`] |
//! | `POST /api/source-control/file` | [`Backend::source_control_file`] |
//! | `POST /api/source-control/action` | [`Backend::source_control_action`] |
//! | `POST /api/source-control/commit` | [`Backend::source_control_commit`] |
//!
//! What the route schemas refused is refused here with the same answer, 400
//! `invalid source control request`.

use std::sync::Arc;

use muxus_core::js::utf16_len;
use muxus_core::source_control::{
    GitFileVersion, GitPaths, GitStashRef, MAX_COMMIT_MESSAGE_LENGTH, SourceControlAction,
    SourceControlActionResponse, SourceControlCommitResponse, SourceControlFileResponse,
    SourceControlStatusResponse, SourceControlTarget, is_git_hash,
};

use super::{ConnectionSources, SourceControl, local_script_runner, wsl_script_runner_through};
use crate::backend::{Backend, Shared};
use crate::error::{ApiError, ApiResult};

const MAX_FOLDERS: usize = 64;
const MAX_PATHS: usize = 5000;

fn invalid() -> ApiError {
    ApiError::bad_request("invalid source control request")
}

fn check(valid: bool) -> ApiResult<()> {
    if valid { Ok(()) } else { Err(invalid()) }
}

fn has_line_break_or_nul(value: &str) -> bool {
    value.contains(['\0', '\r', '\n'])
}

fn check_target(target: &SourceControlTarget) -> ApiResult<()> {
    match target {
        SourceControlTarget::Local => Ok(()),
        SourceControlTarget::Ssh { conn_id } => check((1..=64).contains(&utf16_len(conn_id))),
    }
}

/// A path of the host as its sh takes it: no NUL, no line breaks.
fn is_path(value: &str) -> bool {
    (1..=4096).contains(&utf16_len(value)) && !has_line_break_or_nul(value)
}

fn check_folders(folders: &[String]) -> ApiResult<()> {
    check(folders.len() <= MAX_FOLDERS && folders.iter().all(|folder| is_path(folder)))
}

/// Paths as the status listed them, or every change.
fn check_paths(paths: &GitPaths) -> ApiResult<()> {
    match paths {
        GitPaths::All => Ok(()),
        GitPaths::List(paths) => {
            check(paths.len() <= MAX_PATHS && paths.iter().all(|path| is_path(path)))
        }
    }
}

fn check_stash(stash: &GitStashRef) -> ApiResult<()> {
    check(utf16_len(&stash.reference) <= 32 && utf16_len(&stash.hash) <= 64)
}

fn check_remote(remote: Option<&String>) -> ApiResult<()> {
    check(remote.is_none_or(|remote| utf16_len(remote) <= 200))
}

fn check_action(action: &SourceControlAction) -> ApiResult<()> {
    match action {
        SourceControlAction::Stage { paths } | SourceControlAction::Unstage { paths } => {
            check_paths(paths)
        }
        SourceControlAction::Discard { tracked, untracked } => {
            check_paths(tracked)?;
            check_paths(untracked)
        }
        SourceControlAction::Commit {
            message, remote, ..
        } => {
            check(utf16_len(message) <= MAX_COMMIT_MESSAGE_LENGTH && !message.contains('\0'))?;
            check_remote(remote.as_ref())
        }
        SourceControlAction::Push { remote } => check_remote(remote.as_ref()),
        SourceControlAction::Stash { message, .. } => {
            check(message.as_ref().is_none_or(|message| {
                utf16_len(message) <= 1000 && !has_line_break_or_nul(message)
            }))
        }
        SourceControlAction::StashApply { stash }
        | SourceControlAction::StashPop { stash }
        | SourceControlAction::StashDrop { stash } => check_stash(stash),
        SourceControlAction::UndoCommit
        | SourceControlAction::Fetch
        | SourceControlAction::Pull
        | SourceControlAction::Sync
        | SourceControlAction::Continue { .. }
        | SourceControlAction::Abort { .. } => Ok(()),
    }
}

/// Source control over a backend's live connections, each run under a lease of its own
/// (`sourceControlFor`). Local scripts run in the environment local terminals start from.
pub(crate) fn source_control(shared: &Arc<Shared>) -> SourceControl {
    let state = shared.source_control.clone();
    let environment = shared.clone();
    SourceControl::with_runners(
        Arc::new(ConnectionSources::new(
            shared.connections.clone(),
            shared.wsl.clone(),
        )),
        local_script_runner(move || {
            let shared = environment.clone();
            async move { Some(shared.local_environment_when_read().await.vars) }
        }),
        wsl_script_runner_through(shared.wsl.program().to_string()),
    )
    .sharing(state)
}

impl Backend {
    /// `POST /api/source-control/status`: the repositories `folders` are in, on the computer
    /// or over the live connection `target` names. `changes_only` reads just the changed
    /// files, which is all a count of them needs.
    pub async fn source_control_status(
        &self,
        target: SourceControlTarget,
        folders: Vec<String>,
        changes_only: bool,
    ) -> ApiResult<SourceControlStatusResponse> {
        check_target(&target)?;
        check_folders(&folders)?;
        self.run(move |shared| async move {
            source_control(&shared)
                .status(&target, &folders, changes_only)
                .await
        })
        .await
    }

    /// `POST /api/source-control/file`: one version of a file of the repository at `root`.
    pub async fn source_control_file(
        &self,
        target: SourceControlTarget,
        root: String,
        path: String,
        version: GitFileVersion,
    ) -> ApiResult<SourceControlFileResponse> {
        check_target(&target)?;
        check(is_path(&root) && is_path(&path) && !path.starts_with('-'))?;
        if let GitFileVersion::Rev { rev } = &version {
            check(utf16_len(rev) <= 80)?;
        }
        self.run(move |shared| async move {
            source_control(&shared)
                .file(&target, &root, &path, &version)
                .await
        })
        .await
    }

    /// `POST /api/source-control/action`: does `action` in the repository at `root`, then
    /// reads `folders` again.
    pub async fn source_control_action(
        &self,
        target: SourceControlTarget,
        root: String,
        action: SourceControlAction,
        folders: Vec<String>,
    ) -> ApiResult<SourceControlActionResponse> {
        check_target(&target)?;
        check(is_path(&root))?;
        check_action(&action)?;
        check_folders(&folders)?;
        self.run(move |shared| async move {
            source_control(&shared)
                .action(&target, &root, &action, &folders)
                .await
        })
        .await
    }

    /// `POST /api/source-control/commit`: what a commit changed, with its whole message.
    pub async fn source_control_commit(
        &self,
        target: SourceControlTarget,
        root: String,
        hash: String,
    ) -> ApiResult<SourceControlCommitResponse> {
        check_target(&target)?;
        check(is_path(&root) && is_git_hash(&hash))?;
        self.run(move |shared| async move {
            source_control(&shared).commit(&target, &root, &hash).await
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::source_control::GitOperation;

    fn refused(result: ApiResult<()>) -> bool {
        result.is_err_and(|error| {
            error.status == 400 && error.message == "invalid source control request"
        })
    }

    #[test]
    fn takes_a_target_with_a_connection_named() {
        assert!(check_target(&SourceControlTarget::Local).is_ok());
        assert!(check_target(&SourceControlTarget::ssh("abc")).is_ok());
        assert!(refused(check_target(&SourceControlTarget::ssh(""))));
        assert!(refused(check_target(&SourceControlTarget::ssh(
            "x".repeat(65)
        ))));
    }

    #[test]
    fn takes_only_paths_a_shell_reads_as_one_line() {
        assert!(is_path("/srv/app"));
        assert!(is_path(&"a".repeat(4096)));
        assert!(!is_path(&"a".repeat(4097)));
        assert!(!is_path(""));
        assert!(!is_path("a\nb"));
        assert!(!is_path("a\rb"));
        assert!(!is_path("a\0b"));
        assert!(check_folders(&vec!["/a".to_string(); 64]).is_ok());
        assert!(refused(check_folders(&vec!["/a".to_string(); 65])));
        assert!(refused(check_folders(&["/a".to_string(), String::new()])));
    }

    #[test]
    fn checks_what_each_action_names() {
        let many = GitPaths::List(vec!["a".to_string(); 5001]);
        assert!(refused(check_action(&SourceControlAction::Stage {
            paths: many.clone()
        })));
        assert!(refused(check_action(&SourceControlAction::Discard {
            tracked: GitPaths::All,
            untracked: many,
        })));
        assert!(
            check_action(&SourceControlAction::Unstage {
                paths: GitPaths::All
            })
            .is_ok()
        );
        assert!(refused(check_action(&SourceControlAction::Unstage {
            paths: GitPaths::list(["a\nb"]),
        })));
        assert!(check_action(&SourceControlAction::commit("x".repeat(64 * 1024))).is_ok());
        assert!(refused(check_action(&SourceControlAction::commit(
            "x".repeat(64 * 1024 + 1)
        ))));
        assert!(refused(check_action(&SourceControlAction::commit("a\0b"))));
        assert!(refused(check_action(&SourceControlAction::Push {
            remote: Some("r".repeat(201)),
        })));
        assert!(refused(check_action(&SourceControlAction::Stash {
            untracked: false,
            message: Some("two\nlines".into()),
        })));
        assert!(refused(check_action(&SourceControlAction::Stash {
            untracked: false,
            message: Some("m".repeat(1001)),
        })));
        assert!(refused(check_action(&SourceControlAction::StashPop {
            stash: GitStashRef {
                reference: "s".repeat(33),
                hash: "abcdef1".into(),
            },
        })));
        assert!(
            check_action(&SourceControlAction::Abort {
                operation: GitOperation::Merge
            })
            .is_ok()
        );
    }
}
