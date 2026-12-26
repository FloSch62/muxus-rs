//! `tests/unit/server/source-control.test.ts`, and every action against a real repository in a
//! scratch folder. (What that file tests of `shared/src/source-control.ts` is tested in
//! `muxus_core::source_control`.)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use muxus_core::collate::locale_compare;
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitFileVersion, GitFolderProblem, GitHead,
    GitOperation, GitPaths, GitRemote, GitRepository, GitStashRef, SourceControlAction,
    SourceControlActionResponse, SourceControlFileResponse, SourceControlStatusResponse,
    SourceControlTarget,
};
use tokio::io::AsyncRead;

use super::git_script::{
    LineCount, action_commands, git_action_script, git_commit_script, git_file_script,
    git_status_script, parse_git_action, parse_git_commit, parse_git_file, parse_git_status,
    parse_name_status, parse_numstat, parse_porcelain_v2, redact_remote_url, unquote_git_path,
};
use super::{
    RemoteHost, RunError, ScriptRunner, SourceControl, SourceControlSources, WslScriptRunner,
    decode_wsl_output, local_script_runner, minutes, parse_running_distributions, run_local_script,
    run_remote_script, win32_join, windows_git_shell,
};
use crate::stats::RemoteCommand;

fn change(path: &str, area: GitChangeArea, kind: GitChangeKind) -> GitFileChange {
    GitFileChange::new(path, area, kind)
}

fn counted(mut change: GitFileChange, additions: u32, deletions: u32) -> GitFileChange {
    change.additions = Some(additions);
    change.deletions = Some(deletions);
    change
}

fn paths<const N: usize>(paths: [&str; N]) -> GitPaths {
    GitPaths::list(paths)
}

// --- git output parsing ----------------------------------------------------------------------

#[test]
fn reads_branch_headers_and_every_kind_of_entry_from_porcelain_v2() {
    let parsed = parse_porcelain_v2(&[
        "# branch.oid 1234567890abcdef1234567890abcdef12345678",
        "# branch.head main",
        "# branch.upstream origin/main",
        "# branch.ab +2 -1",
        "1 M. N... 100644 100644 100644 aaa bbb src/a.ts",
        "1 MM N... 100644 100644 100644 aaa bbb src/both.ts",
        "1 .D N... 100644 100644 000000 aaa aaa gone.txt",
        "1 .M SC.. 160000 160000 160000 aaa aaa vendor/lib",
        "2 R. N... 100644 100644 100644 aaa aaa R100 new name.txt\told name.txt",
        "u UU N... 100644 100644 100644 100644 a b c conflict.txt",
        "? \"quote\\\"d.txt\"",
        "? build/",
    ]);
    assert_eq!(
        parsed.head,
        GitHead {
            oid: Some("1234567890abcdef1234567890abcdef12345678".into()),
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ahead: Some(2),
            behind: Some(1),
        }
    );
    use GitChangeArea::{Conflict, Staged, Unstaged, Untracked};
    assert_eq!(
        parsed.changes,
        vec![
            change("src/a.ts", Staged, GitChangeKind::Modified),
            change("src/both.ts", Staged, GitChangeKind::Modified),
            change("src/both.ts", Unstaged, GitChangeKind::Modified),
            change("gone.txt", Unstaged, GitChangeKind::Deleted),
            GitFileChange {
                submodule: true,
                ..change("vendor/lib", Unstaged, GitChangeKind::Modified)
            },
            GitFileChange {
                orig_path: Some("old name.txt".into()),
                ..change("new name.txt", Staged, GitChangeKind::Renamed)
            },
            GitFileChange {
                conflict: Some("both modified".into()),
                ..change("conflict.txt", Conflict, GitChangeKind::Conflict)
            },
            change("quote\"d.txt", Untracked, GitChangeKind::Untracked),
            change("build/", Untracked, GitChangeKind::Untracked),
        ]
    );
    assert!(!parsed.truncated);
}

#[test]
fn knows_an_initial_commit_and_a_detached_head() {
    assert_eq!(
        parse_porcelain_v2(&["# branch.oid (initial)", "# branch.head main"]).head,
        GitHead {
            branch: Some("main".into()),
            ..GitHead::default()
        }
    );
    assert_eq!(
        parse_porcelain_v2(&["# branch.oid abcdef1", "# branch.head (detached)"]).head,
        GitHead {
            oid: Some("abcdef1".into()),
            ..GitHead::default()
        }
    );
}

#[test]
fn says_when_more_files_changed_than_are_listed() {
    let lines: Vec<String> = (0..super::git_script::MAX_LISTED_CHANGES)
        .map(|index| format!("? file-{index}"))
        .collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    assert!(parse_porcelain_v2(&lines).truncated);
    assert!(!parse_porcelain_v2(&lines[1..]).truncated);
}

#[test]
fn names_every_kind_of_conflict_and_change() {
    let parsed = parse_porcelain_v2(&[
        "u DD N... 1 1 1 1 a b c one",
        "u AU N... 1 1 1 1 a b c two",
        "u UD N... 1 1 1 1 a b c three",
        "u UA N... 1 1 1 1 a b c four",
        "u DU N... 1 1 1 1 a b c five",
        "u AA N... 1 1 1 1 a b c six",
        "u XX N... 1 1 1 1 a b c seven",
        "1 A. N... 000000 100644 100644 aaa bbb added",
        "1 T. N... 100644 120000 120000 aaa bbb link",
        "2 C. N... 100644 100644 100644 aaa aaa C100 copy.txt\tsource.txt",
        "2 .R N... 100644 100644 100644 aaa aaa R100 moved later\tbefore",
        "1 too short",
    ]);
    let words: Vec<&str> = parsed
        .changes
        .iter()
        .filter_map(|change| change.conflict.as_deref())
        .collect();
    assert_eq!(
        words,
        [
            "both deleted",
            "added by us",
            "deleted by them",
            "added by them",
            "deleted by us",
            "both added",
            "conflict",
        ]
    );
    let rest: Vec<(&str, GitChangeKind, Option<&str>)> = parsed.changes[7..]
        .iter()
        .map(|change| {
            (
                change.path.as_str(),
                change.kind,
                change.orig_path.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        rest,
        [
            ("added", GitChangeKind::Added, None),
            ("link", GitChangeKind::TypeChanged, None),
            ("copy.txt", GitChangeKind::Copied, Some("source.txt")),
            // Only what is staged names where it came from.
            ("moved later", GitChangeKind::Renamed, None),
        ]
    );
}

#[test]
fn decodes_quoted_paths_octal_utf8_bytes_included() {
    assert_eq!(unquote_git_path("plain.txt"), "plain.txt");
    assert_eq!(unquote_git_path("\"tab\\there.txt\""), "tab\there.txt");
    assert_eq!(unquote_git_path("\"\\303\\274mlaut.txt\""), "ümlaut.txt");
    assert_eq!(unquote_git_path("\"back\\\\slash\""), "back\\slash");
    assert_eq!(unquote_git_path("\"\""), "");
    assert_eq!(unquote_git_path("\""), "\"");
    assert_eq!(unquote_git_path("\"odd\\q\""), "odd\\q");
    assert_eq!(unquote_git_path("\"ünquoted bytes\""), "ünquoted bytes");
}

#[test]
fn counts_lines_and_marks_binary_files() {
    let counts = parse_numstat(&["3\t1\tsrc/a.ts", "-\t-\timage.png", "garbage"]);
    assert_eq!(
        counts.get("src/a.ts"),
        Some(&LineCount {
            additions: Some(3),
            deletions: Some(1),
            binary: false,
        })
    );
    assert_eq!(
        counts.get("image.png"),
        Some(&LineCount {
            binary: true,
            ..LineCount::default()
        })
    );
    assert_eq!(counts.len(), 2);
}

#[test]
fn never_shows_credentials_written_into_a_remote_url() {
    assert_eq!(
        redact_remote_url("https://user:token@github.com/a/b.git"),
        "https://github.com/a/b.git"
    );
    assert_eq!(
        redact_remote_url("git@github.com:a/b.git"),
        "git@github.com:a/b.git"
    );
    assert_eq!(
        redact_remote_url("ssh://git@example.com:2222/a.git"),
        "ssh://example.com:2222/a.git"
    );
    assert_eq!(
        redact_remote_url("https://example.com/a@b.git"),
        "https://example.com/a@b.git"
    );
    assert_eq!(redact_remote_url("/srv/git/a.git"), "/srv/git/a.git");
}

#[test]
fn ignores_a_login_banner_and_treats_a_missing_git_as_such() {
    assert_eq!(
        parse_git_status("Welcome!\n\n@@muxus-git:begin\n\n@@muxus-git:no-git\n"),
        SourceControlStatusResponse::NoGit
    );
    assert_eq!(
        parse_git_status("% Unknown command"),
        SourceControlStatusResponse::Unsupported {
            message: "The host did not run the git script.".into()
        }
    );
}

#[test]
fn says_when_a_folder_holds_more_repositories_than_are_listed() {
    let output = [
        "@@muxus-git:begin",
        "@@muxus-git:folder",
        "/srv",
        "@@muxus-git:children-truncated",
        "@@muxus-git:end",
    ]
    .join("\n");
    assert_eq!(
        parse_git_status(&output),
        SourceControlStatusResponse::Ok {
            git_version: None,
            repositories: vec![],
            problems: vec![GitFolderProblem {
                folder: "/srv".into(),
                message: "More than 30 repositories are in this folder; the first 30 are listed."
                    .into(),
            }],
        }
    );
}

#[test]
fn quotes_every_folder_it_is_given() {
    let script = git_status_script(&["/home/o'neil/repo".to_string()], false);
    assert!(script.contains("mxg_folder '/home/o'\\''neil/repo'"));
}

/// `\bg (diff|log|stash|remote)\b`.
fn reads_details(script: &str) -> bool {
    ["diff", "log", "stash", "remote"].iter().any(|word| {
        script
            .match_indices(&format!("g {word}"))
            .any(|(at, found)| {
                let before = script[..at].chars().next_back();
                let after = script[at + found.len()..].chars().next();
                let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
                !before.is_some_and(is_word) && !after.is_some_and(is_word)
            })
    })
}

#[test]
fn skips_diffs_history_and_remotes_for_the_sidebar_badge() {
    let script = git_status_script(&["/repo".to_string()], true);
    assert!(script.contains("g status --porcelain=v2"));
    assert!(!reads_details(&script));
    assert!(reads_details(&git_status_script(
        &["/repo".to_string()],
        false
    )));
}

#[test]
fn reports_a_repository_git_refuses() {
    let output = [
        "@@muxus-git:begin",
        "@@muxus-git:folder",
        "/srv/shared",
        "@@muxus-git:folder-error",
        "fatal: detected dubious ownership in repository at '/srv/shared'",
        "@@muxus-git:end",
    ]
    .join("\n");
    assert_eq!(
        parse_git_status(&output),
        SourceControlStatusResponse::Ok {
            git_version: None,
            repositories: vec![],
            problems: vec![GitFolderProblem {
                folder: "/srv/shared".into(),
                message: "detected dubious ownership in repository at '/srv/shared'".into(),
            }],
        }
    );
}

#[test]
fn does_not_report_a_folder_that_is_simply_in_no_repository() {
    let output = [
        "@@muxus-git:begin",
        "@@muxus-git:version",
        "git version 2.43.0",
        "@@muxus-git:folder",
        "/tmp",
        "@@muxus-git:folder-error",
        "fatal: not a git repository (or any of the parent directories): .git",
        "@@muxus-git:end",
    ]
    .join("\r\n");
    assert_eq!(
        parse_git_status(&output),
        SourceControlStatusResponse::Ok {
            git_version: Some("2.43.0".into()),
            repositories: vec![],
            problems: vec![],
        }
    );
}

#[test]
fn reads_what_a_commit_changed() {
    assert_eq!(
        parse_name_status(&["M\ta.txt", "R087\told.txt\tnew.txt", "", "X\tunknown", "D"]),
        vec![
            change("a.txt", GitChangeArea::Staged, GitChangeKind::Modified),
            GitFileChange {
                orig_path: Some("old.txt".into()),
                ..change("new.txt", GitChangeArea::Staged, GitChangeKind::Renamed)
            },
        ]
    );
    let output = [
        "@@muxus-git:begin",
        "@@muxus-git:meta",
        "abcdef1234567\t1700000000\tSomeone\tfedcba7654321",
        "@@muxus-git:parent",
        "fedcba7654321",
        "@@muxus-git:files",
        "M\ta.txt",
        "A\timage.png",
        "@@muxus-git:numstat",
        "2\t1\ta.txt",
        "-\t-\timage.png",
        "@@muxus-git:message",
        "",
        "Subject",
        "",
        "Body of the message.",
        "",
        "@@muxus-git:end",
    ]
    .join("\n");
    let commit = parse_git_commit(&output, "abcdef1").expect("parsed");
    assert_eq!(commit.hash, "abcdef1234567");
    assert_eq!(commit.time, 1_700_000_000);
    assert_eq!(commit.author, "Someone");
    assert_eq!(commit.parent.as_deref(), Some("fedcba7654321"));
    assert_eq!(commit.message, "Subject\n\nBody of the message.");
    assert_eq!(
        commit.files,
        vec![
            counted(
                change("a.txt", GitChangeArea::Staged, GitChangeKind::Modified),
                2,
                1
            ),
            GitFileChange {
                binary: true,
                ..change("image.png", GitChangeArea::Staged, GitChangeKind::Added)
            },
        ]
    );
    assert!(!commit.truncated);
    assert_eq!(
        parse_git_commit(
            "@@muxus-git:begin\n@@muxus-git:meta\n@@muxus-git:end\n",
            "abcdef1"
        ),
        Err("The commit abcdef1 is not in the repository.".into())
    );
    assert_eq!(
        parse_git_commit("@@muxus-git:begin\n@@muxus-git:gone\n", "abcdef1"),
        Err("The repository is no longer there.".into())
    );
    assert_eq!(
        parse_git_commit("no markers", "abcdef1"),
        Err("The host did not run the git script.".into())
    );
}

#[test]
fn passes_a_file_on_byte_for_byte() {
    let ok = b"banner\n\n@@muxus-git:begin\n\n@@muxus-git:size\n8\n\n@@muxus-git:content\nl\xc3\xbcne\n\n@@muxus-git:end\n";
    assert_eq!(
        parse_git_file(ok),
        Ok(SourceControlFileResponse::Ok {
            // The file may say anything, a marker included.
            text: "lüne\n\n@@muxus-git:end\n".into()
        })
    );
    assert_eq!(
        parse_git_file(b"\n@@muxus-git:begin\n\n@@muxus-git:missing\n"),
        Ok(SourceControlFileResponse::Missing)
    );
    assert_eq!(
        parse_git_file(b"\n@@muxus-git:begin\n\n@@muxus-git:size\n9000000\n"),
        Ok(SourceControlFileResponse::TooLarge { bytes: 9_000_000 })
    );
    assert_eq!(
        parse_git_file(b"\n@@muxus-git:begin\n\n@@muxus-git:size\n12\n"),
        Ok(SourceControlFileResponse::Missing)
    );
    assert_eq!(
        parse_git_file(
            b"\n@@muxus-git:begin\n\n@@muxus-git:size\n4\n\n@@muxus-git:content\na\0b\n"
        ),
        Ok(SourceControlFileResponse::Binary)
    );
    assert_eq!(
        parse_git_file(b"\n@@muxus-git:begin\n\n@@muxus-git:gone\n"),
        Err("The repository is no longer there.".into())
    );
    assert_eq!(
        parse_git_file(b"nothing"),
        Err("The host did not run the git script.".into())
    );
}

#[test]
fn names_a_file_version_as_git_does() {
    let index = git_file_script("/srv/my repo", "dir/a b.txt", &GitFileVersion::index());
    assert!(index.contains("cd '/srv/my repo' 2>/dev/null || { mxg gone; exit 0; }"));
    assert!(index.contains("g cat-file -s ':dir/a b.txt'"));
    let head = git_file_script("/srv/app", "a.txt", &GitFileVersion::head());
    assert!(head.contains("g cat-file blob HEAD:a.txt"));
    let worktree = git_file_script("/srv/app", "it's.txt", &GitFileVersion::Worktree);
    assert!(worktree.contains("if [ -f 'it'\\''s.txt' ]; then"));
    assert!(worktree.contains("-le 8388608 ]"));
    let commit = git_commit_script("/srv/app", "abcdef1");
    assert!(commit.contains("g rev-parse -q --verify 'abcdef1^1'"));
    assert!(commit.contains("g log -1 --format=%B abcdef1"));
}

// --- source control actions ------------------------------------------------------------------

#[test]
fn passes_paths_to_git_literally_after_a_double_dash() {
    assert_eq!(
        action_commands(&SourceControlAction::Stage {
            paths: paths(["-rf", "it's *"])
        }),
        "gl add -A -- -rf 'it'\\''s *'"
    );
    assert_eq!(
        action_commands(&SourceControlAction::Stage {
            paths: GitPaths::All
        }),
        "g add -A ."
    );
}

#[test]
fn keeps_a_commit_message_out_of_the_shell() {
    let commands = action_commands(&SourceControlAction::Commit {
        message: "fix $(id) `id` \"x\"\n\nbody".into(),
        all: false,
        amend: false,
        push: true,
        remote: None,
    });
    assert!(
        commands.contains("printf '%s' 'fix $(id) `id` \"x\"\n\nbody' | g commit -q -F -"),
        "{commands}"
    );
    assert!(commands.ends_with("&& { g push; }"), "{commands}");
}

#[test]
fn writes_the_commands_of_every_action() {
    let stash = GitStashRef {
        reference: "stash@{1}".into(),
        hash: "abcdef1".into(),
    };
    let has_head = "g rev-parse -q --verify HEAD >/dev/null 2>&1";
    let cases: Vec<(SourceControlAction, String)> = vec![
        (
            SourceControlAction::Stage { paths: paths([]) },
            "true".into(),
        ),
        (
            SourceControlAction::Unstage {
                paths: GitPaths::All,
            },
            format!("if {has_head}; then g reset -q; else g rm -r -q --cached .; fi"),
        ),
        (
            SourceControlAction::Unstage {
                paths: paths(["a b"]),
            },
            format!(
                "if {has_head}; then gl reset -q -- 'a b'; else gl rm -r -q --cached -- 'a b'; fi"
            ),
        ),
        (
            SourceControlAction::Unstage { paths: paths([]) },
            "true".into(),
        ),
        (
            SourceControlAction::Discard {
                tracked: paths(["a.txt"]),
                untracked: paths(["new/"]),
            },
            "gl checkout -q -- a.txt && gl clean -f -d -q -- new/".into(),
        ),
        (
            SourceControlAction::Discard {
                tracked: GitPaths::All,
                untracked: GitPaths::All,
            },
            "g checkout -q -- . && g clean -f -d -q".into(),
        ),
        (
            SourceControlAction::Discard {
                tracked: paths([]),
                untracked: paths([]),
            },
            "true".into(),
        ),
        (
            SourceControlAction::Commit {
                message: " \n".into(),
                all: true,
                amend: true,
                push: true,
                remote: Some("origin".into()),
            },
            "g add -A . && g commit -q --amend --no-edit && { if g rev-parse -q --verify '@{u}' >/dev/null 2>&1; then g push; else g push -u origin HEAD; fi; }".into(),
        ),
        (
            SourceControlAction::UndoCommit,
            "if g rev-parse -q --verify 'HEAD^1' >/dev/null 2>&1; then g reset -q --soft 'HEAD^1'; else { printf '%s\\n' 'This is the first commit: there is no commit before it to go back to.'; false; }; fi".into(),
        ),
        (SourceControlAction::Fetch, "g fetch".into()),
        (SourceControlAction::Pull, "g pull".into()),
        (
            SourceControlAction::Push { remote: None },
            "g push".into(),
        ),
        (
            SourceControlAction::Push {
                remote: Some("fork/one".into()),
            },
            "if g rev-parse -q --verify '@{u}' >/dev/null 2>&1; then g push; else g push -u fork/one HEAD; fi".into(),
        ),
        (SourceControlAction::Sync, "g pull && g push".into()),
        (
            SourceControlAction::Stash {
                untracked: false,
                message: None,
            },
            "g stash".into(),
        ),
        (
            SourceControlAction::Stash {
                untracked: true,
                message: Some("  ".into()),
            },
            "g stash -u".into(),
        ),
        (
            SourceControlAction::Stash {
                untracked: true,
                message: Some(" -wip it's ".into()),
            },
            "case \"$(git --version)\" in ('git version 1.'*|'git version 2.'[0-9].*|'git version 2.1'[0-2].*) g stash save -u ' -wip it'\\''s' ;; (*) g stash push -u -m '-wip it'\\''s' ;; esac".into(),
        ),
        (
            SourceControlAction::StashApply {
                stash: stash.clone(),
            },
            "if [ \"$(g rev-parse -q --verify 'stash@{1}' 2>/dev/null)\" = abcdef1 ]; then g stash apply -q 'stash@{1}'; else { printf '%s\\n' 'The stashes have changed since they were listed. Look again and retry.'; false; }; fi".into(),
        ),
        (
            SourceControlAction::Continue {
                operation: GitOperation::Merge,
            },
            "g commit -q --no-edit".into(),
        ),
        (
            SourceControlAction::Continue {
                operation: GitOperation::CherryPick,
            },
            "g cherry-pick --continue".into(),
        ),
        (
            SourceControlAction::Continue {
                operation: GitOperation::Bisect,
            },
            "{ printf '%s\\n' 'A bisect is finished with Reset.'; false; }".into(),
        ),
        (
            SourceControlAction::Abort {
                operation: GitOperation::Bisect,
            },
            "g bisect reset".into(),
        ),
        (
            SourceControlAction::Abort {
                operation: GitOperation::Rebase,
            },
            "g rebase --abort".into(),
        ),
    ];
    for (action, commands) in cases {
        assert_eq!(action_commands(&action), commands, "{action:?}");
    }
    let pop = action_commands(&SourceControlAction::StashPop {
        stash: stash.clone(),
    });
    assert!(pop.contains("g stash pop -q 'stash@{1}'"));
    let drop = action_commands(&SourceControlAction::StashDrop { stash });
    assert!(drop.contains("g stash drop -q 'stash@{1}'"));
}

#[test]
fn takes_nothing_an_action_printed_for_a_marker() {
    let output = [
        "@@muxus-git:begin",
        "@@muxus-git:action-exit",
        "1",
        "@@muxus-git:action-output",
        "|error: something",
        "|@@muxus-git:repo",
        "|/fake",
        "@@muxus-git:end",
    ]
    .join("\n");
    assert_eq!(
        parse_git_action(&output, "timed out"),
        SourceControlActionResponse {
            ok: false,
            output: "error: something\n@@muxus-git:repo\n/fake".into(),
            status: Some(SourceControlStatusResponse::empty()),
        }
    );
}

#[test]
fn says_so_when_the_action_never_finished() {
    assert_eq!(
        parse_git_action("@@muxus-git:begin\n", "timed out"),
        SourceControlActionResponse {
            ok: false,
            output: "timed out".into(),
            status: None,
        }
    );
    // What it said until then tells more than that it took long.
    let cut_off = "@@muxus-git:begin\n@@muxus-git:action-output\n|Enumerating objects\n";
    assert_eq!(
        parse_git_action(cut_off, "timed out").output,
        "Enumerating objects"
    );
    assert_eq!(
        parse_git_action("nothing", "timed out"),
        SourceControlActionResponse {
            ok: false,
            output: "The host did not run the git script.".into(),
            status: None,
        }
    );
    assert_eq!(
        parse_git_action("@@muxus-git:begin\n@@muxus-git:no-git\n", "timed out"),
        SourceControlActionResponse {
            ok: false,
            output: "git is not installed there.".into(),
            status: Some(SourceControlStatusResponse::NoGit),
        }
    );
    // The action ran, the reading after it was cut off.
    let unread = "@@muxus-git:begin\n@@muxus-git:action-exit\n0\n@@muxus-git:action-output\n|\n";
    assert_eq!(
        parse_git_action(unread, "timed out"),
        SourceControlActionResponse {
            ok: true,
            output: String::new(),
            status: None,
        }
    );
}

#[test]
fn words_the_time_an_action_was_given() {
    assert_eq!(minutes(super::ACTION_TIMEOUT), "a minute");
    assert_eq!(minutes(super::SLOW_ACTION_TIMEOUT), "5 minutes");
}

// --- real repositories -----------------------------------------------------------------------

fn has_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// This process's environment with none of the machine's own git settings, and a home of the
/// test's own.
fn git_env(home: &Path) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let home = home.to_string_lossy().into_owned();
    env.insert("GIT_CONFIG_GLOBAL".into(), "/dev/null".into());
    env.insert("GIT_CONFIG_NOSYSTEM".into(), "1".into());
    env.insert("XDG_CONFIG_HOME".into(), format!("{home}/.config"));
    env.insert("HOME".into(), home);
    env
}

struct NoHosts;

#[async_trait]
impl SourceControlSources for NoHosts {
    fn acquire(&self, _conn_id: &str) -> Option<Box<dyn RemoteHost>> {
        None
    }
}

fn refuse() -> ScriptRunner {
    Arc::new(|_, _, _| {
        Box::pin(async {
            Err(RunError::Failed(crate::ApiError::internal(
                "not on this computer",
            )))
        })
    })
}

fn refuse_wsl() -> WslScriptRunner {
    Arc::new(|_, _, _, _| {
        Box::pin(async {
            Err(RunError::Failed(crate::ApiError::internal(
                "not on Windows",
            )))
        })
    })
}

fn local_source_control(env: &HashMap<String, String>) -> SourceControl {
    let env = env.clone();
    SourceControl::with_runners(
        Arc::new(NoHosts),
        local_script_runner(move || {
            let env = env.clone();
            async move { Some(env) }
        }),
        refuse_wsl(),
    )
}

const LOCAL: SourceControlTarget = SourceControlTarget::Local;

/// A scratch folder with a git of its own settings.
struct Scratch {
    _dir: tempfile::TempDir,
    tmp: PathBuf,
    env: HashMap<String, String>,
    sc: SourceControl,
}

impl Scratch {
    fn new() -> Option<Self> {
        if !has_git() || cfg!(windows) {
            return None;
        }
        let dir = tempfile::tempdir().expect("scratch folder");
        let tmp = std::fs::canonicalize(dir.path()).expect("real path");
        let home = tmp.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = git_env(&home);
        let sc = local_source_control(&env);
        Some(Self {
            _dir: dir,
            tmp,
            env,
            sc,
        })
    }

    fn try_git(&self, cwd: &Path, args: &[&str]) -> Result<String, String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(&self.env)
            .output()
            .expect("git runs");
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(String::from_utf8_lossy(&output.stderr).into_owned())
        }
    }

    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        self.try_git(cwd, args)
            .unwrap_or_else(|error| panic!("git {args:?}: {error}"))
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn write(path: PathBuf, content: impl AsRef<[u8]>) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("folder");
    }
    std::fs::write(path, content).expect("written");
}

fn append(path: PathBuf, content: &str) {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("opened");
    file.write_all(content.as_bytes()).expect("appended");
}

fn repositories(status: SourceControlStatusResponse) -> Vec<GitRepository> {
    match status {
        SourceControlStatusResponse::Ok { repositories, .. } => repositories,
        other => panic!("unexpected status {other:?}"),
    }
}

/// A repository with a stash and changes in every area.
struct Tree {
    scratch: Scratch,
    repo_dir: PathBuf,
    repo: GitRepository,
    problems: Vec<GitFolderProblem>,
    git_version: Option<String>,
}

impl Tree {
    async fn new() -> Option<Self> {
        let scratch = Scratch::new()?;
        let repo_dir = scratch.tmp.join("repo");
        std::fs::create_dir_all(repo_dir.join("sub/deep")).expect("folders");
        let git = |args: &[&str]| scratch.git(&repo_dir, args);
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&[
            "remote",
            "add",
            "origin",
            "https://someone:secret@example.com/repo.git",
        ]);
        write(repo_dir.join("a.txt"), "a\nb\n");
        write(repo_dir.join("sp ace.txt"), "x\n");
        write(repo_dir.join("ümlaut.txt"), "ü\n");
        write(repo_dir.join("sub/deep/keep"), "");
        git(&["add", "."]);
        git(&["commit", "-qm", "first commit"]);
        // A stash, then changes in every area.
        write(repo_dir.join("stashed.txt"), "s\n");
        git(&["add", "stashed.txt"]);
        git(&["stash", "-q"]);
        git(&["mv", "a.txt", "b.txt"]);
        append(repo_dir.join("sp ace.txt"), "y\n");
        git(&["add", "sp ace.txt"]);
        append(repo_dir.join("sp ace.txt"), "z\n");
        std::fs::remove_file(repo_dir.join("ümlaut.txt")).expect("removed");
        write(repo_dir.join("bin.dat"), [0u8, 1, 2, 3]);
        git(&["add", "bin.dat"]);
        write(repo_dir.join("new.txt"), "new\n");

        let status = scratch
            .sc
            .status(
                &LOCAL,
                &[
                    text(&repo_dir.join("sub/deep")),
                    text(&repo_dir),
                    text(&scratch.tmp),
                    text(&scratch.tmp.join("missing")),
                ],
                false,
            )
            .await
            .expect("status");
        let SourceControlStatusResponse::Ok {
            git_version,
            mut repositories,
            problems,
        } = status
        else {
            panic!("unexpected status {status:?}");
        };
        assert_eq!(repositories.len(), 1);
        Some(Self {
            repo: repositories.remove(0),
            repo_dir,
            scratch,
            problems,
            git_version,
        })
    }

    fn root(&self) -> &str {
        &self.repo.root
    }
}

#[tokio::test]
async fn lists_one_repository_for_every_folder_inside_it() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let repo = &tree.repo;
    assert_eq!(repo.root, text(&tree.repo_dir));
    // The temporary folder holds the repository one level down, so it leads there too.
    assert_eq!(
        repo.folders,
        [
            text(&tree.repo_dir.join("sub/deep")),
            text(&tree.repo_dir),
            text(&tree.scratch.tmp),
        ]
    );
    assert_eq!(repo.head.branch.as_deref(), Some("main"));
    assert_eq!(
        repo.remotes,
        [GitRemote {
            name: "origin".into(),
            url: "https://example.com/repo.git".into(),
        }]
    );
    assert_eq!(
        tree.problems,
        [GitFolderProblem {
            folder: text(&tree.scratch.tmp.join("missing")),
            message: "The folder cannot be opened.".into(),
        }]
    );
    assert!(
        tree.git_version
            .as_deref()
            .is_some_and(|version| version.starts_with(|c: char| c.is_ascii_digit()))
    );
}

#[tokio::test]
async fn finds_the_same_changes_for_the_badge_without_loading_repository_details() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let status = tree
        .scratch
        .sc
        .status(
            &LOCAL,
            &[text(&tree.repo_dir), text(&tree.scratch.tmp)],
            true,
        )
        .await
        .expect("status");
    let found = repositories(status);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0],
        GitRepository {
            root: text(&tree.repo_dir),
            folders: vec![text(&tree.repo_dir), text(&tree.scratch.tmp)],
            head: GitHead::default(),
            operation: None,
            changes: tree
                .repo
                .changes
                .iter()
                .map(|change| GitFileChange {
                    additions: None,
                    deletions: None,
                    binary: false,
                    ..change.clone()
                })
                .collect(),
            truncated: false,
            stashes: vec![],
            commits: vec![],
            remotes: vec![],
        }
    );
}

#[tokio::test]
async fn sorts_the_changes_into_their_areas_with_line_counts() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let by = |area: GitChangeArea| {
        let mut changes: Vec<GitFileChange> = tree
            .repo
            .changes
            .iter()
            .filter(|change| change.area == area)
            .cloned()
            .collect();
        changes.sort_by(|a, b| locale_compare(&a.path, &b.path));
        changes
    };
    use GitChangeArea::{Staged, Unstaged, Untracked};
    assert_eq!(
        by(Staged),
        vec![
            GitFileChange {
                orig_path: Some("a.txt".into()),
                ..change("b.txt", Staged, GitChangeKind::Renamed)
            },
            GitFileChange {
                binary: true,
                ..change("bin.dat", Staged, GitChangeKind::Added)
            },
            counted(change("sp ace.txt", Staged, GitChangeKind::Modified), 1, 0),
        ]
    );
    assert_eq!(
        by(Unstaged),
        vec![
            counted(
                change("sp ace.txt", Unstaged, GitChangeKind::Modified),
                1,
                0
            ),
            counted(change("ümlaut.txt", Unstaged, GitChangeKind::Deleted), 0, 1),
        ]
    );
    assert_eq!(
        by(Untracked),
        vec![change("new.txt", Untracked, GitChangeKind::Untracked)]
    );
}

#[tokio::test]
async fn lists_the_commits_and_the_stash() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let repo = &tree.repo;
    assert_eq!(repo.commits.len(), 1);
    assert_eq!(repo.commits[0].subject, "first commit");
    assert_eq!(repo.commits[0].author, "Test");
    assert!(repo.commits[0].refs.contains(&"HEAD -> main".to_string()));
    assert_eq!(repo.commits[0].short_hash, &repo.commits[0].hash[..7]);
    assert!(repo.commits[0].time > 1_600_000_000);
    assert_eq!(repo.stashes.len(), 1);
    assert_eq!(repo.stashes[0].reference, "stash@{0}");
    assert!(repo.stashes[0].message.contains("first commit"));
}

#[tokio::test]
async fn reads_a_file_from_the_index_the_working_tree_and_a_commit() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let sc = &tree.scratch.sc;
    let ok = |text: &str| SourceControlFileResponse::Ok { text: text.into() };
    assert_eq!(
        sc.file(&LOCAL, tree.root(), "sp ace.txt", &GitFileVersion::index())
            .await,
        Ok(ok("x\ny\n"))
    );
    assert_eq!(
        sc.file(&LOCAL, tree.root(), "sp ace.txt", &GitFileVersion::Worktree)
            .await,
        Ok(ok("x\ny\nz\n"))
    );
    assert_eq!(
        sc.file(&LOCAL, tree.root(), "ümlaut.txt", &GitFileVersion::head())
            .await,
        Ok(ok("ü\n"))
    );
    assert_eq!(
        sc.file(&LOCAL, tree.root(), "ümlaut.txt", &GitFileVersion::Worktree)
            .await,
        Ok(SourceControlFileResponse::Missing)
    );
    assert_eq!(
        sc.file(&LOCAL, tree.root(), "bin.dat", &GitFileVersion::index())
            .await,
        Ok(SourceControlFileResponse::Binary)
    );
    let refused = sc
        .file(&LOCAL, tree.root(), "x", &GitFileVersion::rev("HEAD;id"))
        .await
        .expect_err("refused");
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (400, "invalid revision")
    );
    // A commit by its hash, and the one before it.
    let first = &tree.repo.commits[0].hash;
    assert_eq!(
        sc.file(
            &LOCAL,
            tree.root(),
            "a.txt",
            &GitFileVersion::rev(first.clone())
        )
        .await,
        Ok(ok("a\nb\n"))
    );
    assert_eq!(
        sc.file(
            &LOCAL,
            tree.root(),
            "a.txt",
            &GitFileVersion::rev(format!("{first}^1"))
        )
        .await,
        Ok(SourceControlFileResponse::Missing)
    );
    let gone = sc
        .file(
            &LOCAL,
            &text(&tree.scratch.tmp.join("missing")),
            "a.txt",
            &GitFileVersion::Worktree,
        )
        .await
        .expect_err("gone");
    assert_eq!(
        (gone.status, gone.message.as_str()),
        (500, "The repository is no longer there.")
    );
}

#[tokio::test]
async fn does_not_read_a_file_larger_than_can_be_compared() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let bytes = 8 * 1024 * 1024 + 1;
    write(tree.repo_dir.join("large.txt"), vec![b'x'; bytes]);
    assert_eq!(
        tree.scratch
            .sc
            .file(&LOCAL, tree.root(), "large.txt", &GitFileVersion::Worktree)
            .await,
        Ok(SourceControlFileResponse::TooLarge {
            bytes: bytes as u64
        })
    );
    // Exactly the limit is still read.
    write(tree.repo_dir.join("large.txt"), vec![b'x'; bytes - 1]);
    let read = tree
        .scratch
        .sc
        .file(&LOCAL, tree.root(), "large.txt", &GitFileVersion::Worktree)
        .await
        .expect("read");
    assert!(matches!(read, SourceControlFileResponse::Ok { text } if text.len() == bytes - 1));
}

#[tokio::test]
async fn lists_what_a_commit_and_a_stash_changed() {
    let Some(tree) = Tree::new().await else {
        return;
    };
    let sc = &tree.scratch.sc;
    let first = &tree.repo.commits[0].hash;
    let commit = sc.commit(&LOCAL, tree.root(), first).await.expect("commit");
    assert_eq!(commit.message, "first commit");
    assert_eq!(commit.parent, None);
    assert_eq!(commit.hash, *first);
    assert_eq!(commit.author, "Test");
    let mut files: Vec<&str> = commit.files.iter().map(|file| file.path.as_str()).collect();
    files.sort_unstable();
    assert_eq!(
        files,
        ["a.txt", "sp ace.txt", "sub/deep/keep", "ümlaut.txt"]
    );
    let stash = sc
        .commit(&LOCAL, tree.root(), &tree.repo.stashes[0].hash)
        .await
        .expect("stash");
    assert_eq!(stash.parent.as_deref(), Some(first.as_str()));
    assert_eq!(
        stash.files,
        vec![counted(
            change("stashed.txt", GitChangeArea::Staged, GitChangeKind::Added),
            1,
            0
        )]
    );
    // By its short hash too, as a row of the history names it.
    let short = sc
        .commit(&LOCAL, tree.root(), &tree.repo.commits[0].short_hash)
        .await
        .expect("commit");
    assert_eq!(short.hash, *first);
    let unknown = sc
        .commit(&LOCAL, tree.root(), "0123456789abcdef")
        .await
        .expect_err("unknown");
    assert_eq!(
        unknown.message,
        "The commit 0123456789abcdef is not in the repository."
    );
    let refused = sc
        .commit(&LOCAL, tree.root(), "HEAD")
        .await
        .expect_err("refused");
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (400, "invalid commit")
    );
}

#[tokio::test]
async fn lists_the_repositories_directly_inside_a_folder_that_is_not_one() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let parent = scratch.tmp.join("projects");
    for name in ["alpha", "beta"] {
        let dir = parent.join(name);
        std::fs::create_dir_all(&dir).expect("folder");
        let branch = if name == "alpha" { "main" } else { "dev" };
        scratch.git(&dir, &["init", "-q", "-b", branch]);
    }
    // Two levels down is not looked at.
    std::fs::create_dir_all(parent.join("plain/deeper")).expect("folders");
    scratch.git(&parent.join("plain/deeper"), &["init", "-q"]);
    let status = scratch
        .sc
        .status(&LOCAL, &[text(&parent)], false)
        .await
        .expect("status");
    let SourceControlStatusResponse::Ok {
        repositories,
        problems,
        ..
    } = status
    else {
        panic!("unexpected status {status:?}");
    };
    let found: Vec<(String, Option<&str>, &[String])> = repositories
        .iter()
        .map(|found| {
            (
                muxus_core::source_control::repository_name(&found.root).to_string(),
                found.head.branch.as_deref(),
                found.folders.as_slice(),
            )
        })
        .collect();
    let folders = [text(&parent)];
    assert_eq!(
        found,
        [
            ("alpha".to_string(), Some("main"), folders.as_slice()),
            ("beta".to_string(), Some("dev"), folders.as_slice()),
        ]
    );
    assert_eq!(problems, []);
}

#[tokio::test]
async fn reads_nothing_for_no_folder() {
    let sc = SourceControl::with_runners(Arc::new(NoHosts), refuse(), refuse_wsl());
    assert_eq!(
        sc.status(&LOCAL, &[], false).await,
        Ok(SourceControlStatusResponse::empty())
    );
    assert_eq!(
        sc.status(&LOCAL, &["  ".to_string(), String::new()], false)
            .await,
        Ok(SourceControlStatusResponse::empty())
    );
}

// --- actions on a real repository ------------------------------------------------------------

/// A repository with one commit and a bare remote beside it.
struct Lab {
    scratch: Scratch,
    remote_dir: PathBuf,
    repo_dir: PathBuf,
    other_dir: PathBuf,
}

impl Lab {
    fn new() -> Option<Self> {
        let scratch = Scratch::new()?;
        let remote_dir = scratch.tmp.join("remote.git");
        let repo_dir = scratch.tmp.join("repo");
        let other_dir = scratch.tmp.join("other");
        std::fs::create_dir_all(&remote_dir).expect("folder");
        scratch.git(&remote_dir, &["init", "-q", "--bare", "-b", "main"]);
        std::fs::create_dir_all(&repo_dir).expect("folder");
        let lab = Self {
            scratch,
            remote_dir,
            repo_dir,
            other_dir,
        };
        lab.git(&["init", "-q", "-b", "main"]);
        lab.git(&["config", "user.email", "test@example.com"]);
        lab.git(&["config", "user.name", "Test"]);
        lab.git(&["config", "pull.ff", "only"]);
        lab.git(&["remote", "add", "origin", &text(&lab.remote_dir)]);
        lab.write("a.txt", "a\n");
        lab.write("b.txt", "b\n");
        lab.git(&["add", "."]);
        lab.git(&["commit", "-qm", "first"]);
        Some(lab)
    }

    fn git(&self, args: &[&str]) -> String {
        self.scratch.git(&self.repo_dir, args)
    }

    fn git_in(&self, cwd: &Path, args: &[&str]) -> String {
        self.scratch.git(cwd, args)
    }

    fn write(&self, name: &str, content: &str) {
        write(self.repo_dir.join(name), content);
    }

    async fn act(&self, action: SourceControlAction) -> SourceControlActionResponse {
        self.act_in(&self.repo_dir, action).await
    }

    async fn act_in(
        &self,
        root: &Path,
        action: SourceControlAction,
    ) -> SourceControlActionResponse {
        self.scratch
            .sc
            .action(&LOCAL, &text(root), &action, &[text(&self.repo_dir)])
            .await
            .expect("the action ran")
    }

    /// The repository as it is now.
    async fn read(&self) -> GitRepository {
        repo_of(
            &self
                .act(SourceControlAction::Stage { paths: paths([]) })
                .await,
        )
    }

    /// Two branches that changed the same line: `main` is checked out, `side` is the other.
    fn diverge(&self) {
        self.git(&["checkout", "-q", "-b", "side"]);
        self.write("a.txt", "side\n");
        self.git(&["commit", "-qam", "side"]);
        self.git(&["checkout", "-q", "main"]);
        self.write("a.txt", "main\n");
        self.git(&["commit", "-qam", "main"]);
    }
}

fn repo_of(result: &SourceControlActionResponse) -> GitRepository {
    match &result.status {
        Some(SourceControlStatusResponse::Ok { repositories, .. }) => repositories[0].clone(),
        _ => panic!("no status after the action: {}", result.output),
    }
}

fn area_word(area: GitChangeArea) -> &'static str {
    match area {
        GitChangeArea::Staged => "staged",
        GitChangeArea::Unstaged => "unstaged",
        GitChangeArea::Untracked => "untracked",
        GitChangeArea::Conflict => "conflict",
    }
}

fn kind_word(kind: GitChangeKind) -> &'static str {
    match kind {
        GitChangeKind::Modified => "modified",
        GitChangeKind::Added => "added",
        GitChangeKind::Deleted => "deleted",
        GitChangeKind::Renamed => "renamed",
        GitChangeKind::Copied => "copied",
        GitChangeKind::TypeChanged => "type-changed",
        GitChangeKind::Untracked => "untracked",
        GitChangeKind::Conflict => "conflict",
    }
}

fn areas(repo: &GitRepository) -> Vec<String> {
    let mut areas: Vec<String> = repo
        .changes
        .iter()
        .map(|change| {
            format!(
                "{} {} {}",
                area_word(change.area),
                kind_word(change.kind),
                change.path
            )
        })
        .collect();
    areas.sort_unstable();
    areas
}

fn stage(paths: GitPaths) -> SourceControlAction {
    SourceControlAction::Stage { paths }
}

fn unstage(paths: GitPaths) -> SourceControlAction {
    SourceControlAction::Unstage { paths }
}

fn discard(tracked: GitPaths, untracked: GitPaths) -> SourceControlAction {
    SourceControlAction::Discard { tracked, untracked }
}

fn commit_all(message: &str) -> SourceControlAction {
    SourceControlAction::Commit {
        message: message.into(),
        all: true,
        amend: false,
        push: false,
        remote: None,
    }
}

#[tokio::test]
async fn stages_and_unstages_exactly_the_files_named_and_reads_the_status_after() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "a\nmore\n");
    lab.write("star*.txt", "glob\n");
    lab.write("start.txt", "not the glob\n");
    lab.write(":colon", "magic\n");
    lab.write("dir/inside.txt", "x\n");

    let staged = lab
        .act(stage(paths(["a.txt", "star*.txt", ":colon", "dir/"])))
        .await;
    assert!(staged.ok, "{}", staged.output);
    assert_eq!(
        areas(&repo_of(&staged)),
        [
            "staged added :colon",
            "staged added dir/inside.txt",
            "staged added star*.txt",
            "staged modified a.txt",
            "untracked untracked start.txt",
        ]
    );

    let unstaged = lab.act(unstage(paths(["a.txt", ":colon"]))).await;
    assert!(unstaged.ok, "{}", unstaged.output);
    assert_eq!(
        areas(&repo_of(&unstaged)),
        [
            "staged added dir/inside.txt",
            "staged added star*.txt",
            "unstaged modified a.txt",
            "untracked untracked :colon",
            "untracked untracked start.txt",
        ]
    );

    assert!(lab.act(stage(GitPaths::All)).await.ok);
    let all = lab.read().await;
    assert!(
        all.changes
            .iter()
            .all(|change| change.area == GitChangeArea::Staged)
    );
    assert_eq!(all.changes.len(), 5);
    let none = lab.act(unstage(GitPaths::All)).await;
    assert!(none.ok);
    assert!(
        repo_of(&none)
            .changes
            .iter()
            .all(|change| change.area != GitChangeArea::Staged)
    );
}

#[tokio::test]
async fn unstages_a_rename_by_both_its_names() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.git(&["mv", "b.txt", "c.txt"]);
    let result = lab.act(unstage(paths(["c.txt", "b.txt"]))).await;
    let areas = areas(&repo_of(&result));
    assert!(
        areas.contains(&"unstaged deleted b.txt".to_string()),
        "{areas:?}"
    );
    assert!(
        areas.contains(&"untracked untracked c.txt".to_string()),
        "{areas:?}"
    );
}

#[tokio::test]
async fn does_nothing_with_an_empty_list_of_paths() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("b.txt", "b\nchanged\n");
    let staged = lab.act(stage(paths([]))).await;
    let unstaged = lab.act(unstage(paths([]))).await;
    let discarded = lab.act(discard(paths([]), paths([]))).await;
    for result in [staged, unstaged, discarded] {
        assert!(result.ok);
        let repo = repo_of(&result);
        assert!(areas(&repo).contains(&"unstaged modified b.txt".to_string()));
        assert!(
            !repo
                .changes
                .iter()
                .any(|change| change.area == GitChangeArea::Staged)
        );
    }
}

#[tokio::test]
async fn discards_changes_and_deletes_untracked_files() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "a\nmore\n");
    lab.write("star*.txt", "glob\n");
    lab.write("start.txt", "not the glob\n");
    lab.write(":colon", "magic\n");
    lab.write("dir/inside.txt", "x\n");
    let one = lab
        .act(discard(paths(["a.txt"]), paths(["start.txt", "dir/"])))
        .await;
    assert!(one.ok, "{}", one.output);
    assert_eq!(
        areas(&repo_of(&one)),
        [
            "untracked untracked :colon",
            "untracked untracked star*.txt"
        ]
    );
    assert_eq!(
        std::fs::read_to_string(lab.repo_dir.join("a.txt")).expect("read"),
        "a\n"
    );
    assert!(!lab.repo_dir.join("dir").exists());
    lab.write("b.txt", "changed\n");
    let all = lab.act(discard(GitPaths::All, GitPaths::All)).await;
    assert!(all.ok, "{}", all.output);
    assert_eq!(repo_of(&all).changes, []);
    assert!(!lab.repo_dir.join("star*.txt").exists());
}

#[tokio::test]
async fn discards_back_to_what_is_staged() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "staged\n");
    lab.git(&["add", "a.txt"]);
    lab.write("a.txt", "later\n");
    let result = lab.act(discard(paths(["a.txt"]), paths([]))).await;
    assert!(result.ok, "{}", result.output);
    assert_eq!(areas(&repo_of(&result)), ["staged modified a.txt"]);
    assert_eq!(
        std::fs::read_to_string(lab.repo_dir.join("a.txt")).expect("read"),
        "staged\n"
    );
}

#[tokio::test]
async fn commits_a_message_as_written_amends_it_and_takes_it_back() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "a\nb\n");
    let message = "it's \"quoted\" $(id) `id`\n\n# not a comment\nbody";
    let nothing = lab.act(SourceControlAction::commit(message)).await;
    assert!(!nothing.ok);
    assert!(
        nothing.output.contains("no changes added to commit")
            || nothing.output.contains("nothing to commit")
            || nothing.output.contains("nothing added to commit"),
        "{}",
        nothing.output
    );

    let made = lab.act(commit_all(message)).await;
    assert!(made.ok, "{}", made.output);
    assert_eq!(lab.git(&["log", "-1", "--format=%B"]).trim(), message);
    assert_eq!(
        repo_of(&made).commits[0].subject,
        "it's \"quoted\" $(id) `id`"
    );

    lab.write("b.txt", "b\nc\n");
    let amended = lab
        .act(SourceControlAction::Commit {
            message: String::new(),
            all: true,
            amend: true,
            push: false,
            remote: None,
        })
        .await;
    assert!(amended.ok, "{}", amended.output);
    assert_eq!(lab.git(&["log", "-1", "--format=%B"]).trim(), message);
    let shown = lab.git(&["show", "--name-only", "--format=", "HEAD"]);
    let mut names: Vec<&str> = shown.trim().split('\n').collect();
    names.sort_unstable();
    assert_eq!(names, ["a.txt", "b.txt"]);

    let empty = lab.act(SourceControlAction::commit("  ")).await;
    assert!(!empty.ok);

    let undone = lab.act(SourceControlAction::UndoCommit).await;
    assert!(undone.ok, "{}", undone.output);
    assert_eq!(
        areas(&repo_of(&undone)),
        ["staged modified a.txt", "staged modified b.txt"]
    );
    let subjects: Vec<String> = repo_of(&undone)
        .commits
        .into_iter()
        .map(|commit| commit.subject)
        .collect();
    assert_eq!(subjects, ["first"]);
    let first = lab.act(SourceControlAction::UndoCommit).await;
    assert!(!first.ok);
    assert!(first.output.contains("first commit"), "{}", first.output);
}

#[tokio::test]
async fn amends_the_message_of_the_last_commit() {
    let Some(lab) = Lab::new() else {
        return;
    };
    let amended = lab
        .act(SourceControlAction::Commit {
            message: "first, reworded".into(),
            all: false,
            amend: true,
            push: false,
            remote: None,
        })
        .await;
    assert!(amended.ok, "{}", amended.output);
    let repo = repo_of(&amended);
    assert_eq!(repo.commits.len(), 1);
    assert_eq!(repo.commits[0].subject, "first, reworded");
}

#[tokio::test]
async fn publishes_a_branch_then_pushes_pulls_and_syncs_with_its_upstream() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "a\nb\n");
    lab.git(&["add", "a.txt"]);
    assert!(lab.act(SourceControlAction::commit("second")).await.ok);
    // Without a remote named, a branch that has no upstream is not pushed anywhere.
    let unpublished = lab.act(SourceControlAction::Push { remote: None }).await;
    assert!(!unpublished.ok);
    assert!(
        unpublished.output.contains("no upstream branch"),
        "{}",
        unpublished.output
    );
    let published = lab
        .act(SourceControlAction::Push {
            remote: Some("origin".into()),
        })
        .await;
    assert!(published.ok, "{}", published.output);
    let head = repo_of(&published).head;
    assert_eq!(
        (
            head.branch.as_deref(),
            head.upstream.as_deref(),
            head.ahead,
            head.behind
        ),
        (Some("main"), Some("origin/main"), Some(0), Some(0))
    );

    let other = lab.other_dir.clone();
    lab.git_in(
        &lab.scratch.tmp,
        &["clone", "-q", &text(&lab.remote_dir), &text(&other)],
    );
    lab.git_in(&other, &["config", "user.email", "other@example.com"]);
    lab.git_in(&other, &["config", "user.name", "Other"]);
    write(other.join("from-other.txt"), "o\n");
    lab.git_in(&other, &["add", "."]);
    lab.git_in(&other, &["commit", "-qm", "from the other clone"]);
    lab.git_in(&other, &["push", "-q"]);

    let fetched = lab.act(SourceControlAction::Fetch).await;
    assert!(fetched.ok, "{}", fetched.output);
    assert_eq!(repo_of(&fetched).head.behind, Some(1));
    let pulled = lab.act(SourceControlAction::Pull).await;
    assert!(pulled.ok, "{}", pulled.output);
    assert_eq!(repo_of(&pulled).commits[0].subject, "from the other clone");

    lab.write("a.txt", "synced\n");
    let pushed = lab
        .act(SourceControlAction::Commit {
            message: "commit and push".into(),
            all: true,
            amend: false,
            push: true,
            remote: None,
        })
        .await;
    assert!(pushed.ok, "{}", pushed.output);
    assert_eq!(
        lab.git_in(&lab.remote_dir, &["log", "-1", "--format=%s"])
            .trim(),
        "commit and push"
    );

    lab.git_in(&other, &["pull", "-q"]);
    write(other.join("from-other.txt"), "o2\n");
    lab.git_in(&other, &["commit", "-qam", "again from the other clone"]);
    lab.git_in(&other, &["push", "-q"]);
    lab.write("b.txt", "ahead\n");
    assert!(lab.act(commit_all("ahead of the other clone")).await.ok);
    // Behind and ahead: a fast-forward-only pull refuses, and so does the sync.
    let refused = lab.act(SourceControlAction::Sync).await;
    assert!(!refused.ok);
    assert!(lab.act(SourceControlAction::UndoCommit).await.ok);
    assert!(lab.act(discard(GitPaths::All, GitPaths::All)).await.ok);
    assert!(lab.act(unstage(GitPaths::All)).await.ok);
    assert!(lab.act(discard(GitPaths::All, GitPaths::All)).await.ok);
    let synced = lab.act(SourceControlAction::Sync).await;
    assert!(synced.ok, "{}", synced.output);
    let head = repo_of(&synced).head;
    assert_eq!((head.ahead, head.behind), (Some(0), Some(0)));
    assert_eq!(
        repo_of(&synced).commits[0].subject,
        "again from the other clone"
    );
}

#[tokio::test]
async fn commits_and_publishes_a_branch_in_one_go() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "published\n");
    let result = lab
        .act(SourceControlAction::Commit {
            message: "commit and publish".into(),
            all: true,
            amend: false,
            push: true,
            remote: Some("origin".into()),
        })
        .await;
    assert!(result.ok, "{}", result.output);
    assert_eq!(
        repo_of(&result).head.upstream.as_deref(),
        Some("origin/main")
    );
    assert_eq!(
        lab.git_in(&lab.remote_dir, &["log", "-1", "--format=%s"])
            .trim(),
        "commit and publish"
    );
    let refused = lab
        .scratch
        .sc
        .action(
            &LOCAL,
            &text(&lab.repo_dir),
            &SourceControlAction::Push {
                remote: Some("--upload-pack=x".into()),
            },
            &[],
        )
        .await
        .expect_err("refused");
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (400, "invalid remote")
    );
}

#[tokio::test]
async fn stashes_with_a_message_then_applies_pops_and_drops_by_the_stash_meant() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "stash me\n");
    lab.write("new.txt", "untracked\n");
    let stashed = lab
        .act(SourceControlAction::Stash {
            untracked: true,
            message: Some("work in progress".into()),
        })
        .await;
    assert!(stashed.ok, "{}", stashed.output);
    let repo = repo_of(&stashed);
    assert_eq!(repo.changes, []);
    assert_eq!(repo.stashes[0].reference, "stash@{0}");
    assert!(repo.stashes[0].message.contains("work in progress"));
    let stash = GitStashRef {
        reference: repo.stashes[0].reference.clone(),
        hash: repo.stashes[0].hash.clone(),
    };

    let wrong = lab
        .act(SourceControlAction::StashDrop {
            stash: GitStashRef {
                reference: "stash@{0}".into(),
                hash: "a".repeat(40),
            },
        })
        .await;
    assert!(!wrong.ok);
    assert!(wrong.output.contains("changed since"), "{}", wrong.output);

    let applied = lab
        .act(SourceControlAction::StashApply {
            stash: stash.clone(),
        })
        .await;
    assert!(applied.ok, "{}", applied.output);
    assert_eq!(
        areas(&repo_of(&applied)),
        ["unstaged modified a.txt", "untracked untracked new.txt"]
    );
    assert_eq!(repo_of(&applied).stashes.len(), 1);
    lab.act(discard(GitPaths::All, GitPaths::All)).await;

    let popped = lab.act(SourceControlAction::StashPop { stash }).await;
    assert!(popped.ok, "{}", popped.output);
    assert_eq!(repo_of(&popped).stashes, []);

    let plain = lab
        .act(SourceControlAction::Stash {
            untracked: false,
            message: None,
        })
        .await;
    assert!(plain.ok, "{}", plain.output);
    // Untracked files stay unless they are asked for.
    assert_eq!(areas(&repo_of(&plain)), ["untracked untracked new.txt"]);
    let again = lab.read().await.stashes[0].clone();
    let dropped = lab
        .act(SourceControlAction::StashDrop {
            stash: GitStashRef {
                reference: again.reference,
                hash: again.hash,
            },
        })
        .await;
    assert!(dropped.ok, "{}", dropped.output);
    assert_eq!(repo_of(&dropped).stashes, []);
    lab.act(discard(paths([]), GitPaths::All)).await;
    assert_eq!(lab.read().await.changes, []);

    let refused = lab
        .scratch
        .sc
        .action(
            &LOCAL,
            &text(&lab.repo_dir),
            &SourceControlAction::StashPop {
                stash: GitStashRef {
                    reference: "stash@{0}; id".into(),
                    hash: "abcdef1".into(),
                },
            },
            &[],
        )
        .await
        .expect_err("refused");
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (400, "invalid stash")
    );
}

#[tokio::test]
async fn stashes_under_a_message_that_starts_like_an_option() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "stash me\n");
    let stashed = lab
        .act(SourceControlAction::Stash {
            untracked: false,
            message: Some("--all of it's \"work\"".into()),
        })
        .await;
    assert!(stashed.ok, "{}", stashed.output);
    let repo = repo_of(&stashed);
    assert_eq!(repo.changes, []);
    assert!(
        repo.stashes[0].message.ends_with("--all of it's \"work\""),
        "{}",
        repo.stashes[0].message
    );
}

#[tokio::test]
async fn aborts_a_merge_with_conflicts() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.diverge();
    // The conflict is the point.
    let _ = lab.scratch.try_git(&lab.repo_dir, &["merge", "-q", "side"]);
    let before = lab.read().await;
    assert_eq!(before.operation, Some(GitOperation::Merge));
    assert_eq!(areas(&before), ["conflict conflict a.txt"]);
    assert_eq!(before.changes[0].conflict.as_deref(), Some("both modified"));
    let aborted = lab
        .act(SourceControlAction::Abort {
            operation: GitOperation::Merge,
        })
        .await;
    assert!(aborted.ok, "{}", aborted.output);
    assert_eq!(repo_of(&aborted).operation, None);
    assert_eq!(repo_of(&aborted).changes, []);
}

#[tokio::test]
async fn finishes_a_merge_once_its_conflicts_are_staged() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.diverge();
    let _ = lab.scratch.try_git(&lab.repo_dir, &["merge", "-q", "side"]);
    let early = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::Merge,
        })
        .await;
    assert!(!early.ok);
    assert_eq!(repo_of(&early).operation, Some(GitOperation::Merge));
    lab.write("a.txt", "both\n");
    let resolved = lab.act(stage(paths(["a.txt"]))).await;
    assert_eq!(areas(&repo_of(&resolved)), ["staged modified a.txt"]);
    let finished = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::Merge,
        })
        .await;
    assert!(finished.ok, "{}", finished.output);
    let repo = repo_of(&finished);
    assert_eq!(repo.operation, None);
    assert_eq!(repo.changes, []);
    assert!(
        repo.commits[0].subject.starts_with("Merge branch 'side'"),
        "{}",
        repo.commits[0].subject
    );
}

#[tokio::test]
async fn continues_and_aborts_a_rebase() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.diverge();
    lab.git(&["checkout", "-q", "side"]);
    let _ = lab
        .scratch
        .try_git(&lab.repo_dir, &["rebase", "-q", "main"]);
    let before = lab.read().await;
    assert_eq!(before.operation, Some(GitOperation::Rebase));
    assert_eq!(areas(&before), ["conflict conflict a.txt"]);
    let aborted = lab
        .act(SourceControlAction::Abort {
            operation: GitOperation::Rebase,
        })
        .await;
    assert!(aborted.ok, "{}", aborted.output);
    assert_eq!(repo_of(&aborted).operation, None);
    assert_eq!(repo_of(&aborted).head.branch.as_deref(), Some("side"));

    let _ = lab
        .scratch
        .try_git(&lab.repo_dir, &["rebase", "-q", "main"]);
    lab.write("a.txt", "side on main\n");
    lab.act(stage(paths(["a.txt"]))).await;
    let continued = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::Rebase,
        })
        .await;
    assert!(continued.ok, "{}", continued.output);
    let repo = repo_of(&continued);
    assert_eq!(repo.operation, None);
    assert_eq!(repo.head.branch.as_deref(), Some("side"));
    let subjects: Vec<&str> = repo
        .commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert_eq!(subjects, ["side", "main", "first"]);
}

#[tokio::test]
async fn continues_and_aborts_a_cherry_pick() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.diverge();
    let _ = lab.scratch.try_git(&lab.repo_dir, &["cherry-pick", "side"]);
    let before = lab.read().await;
    assert_eq!(before.operation, Some(GitOperation::CherryPick));
    let aborted = lab
        .act(SourceControlAction::Abort {
            operation: GitOperation::CherryPick,
        })
        .await;
    assert!(aborted.ok, "{}", aborted.output);
    assert_eq!(repo_of(&aborted).operation, None);

    let _ = lab.scratch.try_git(&lab.repo_dir, &["cherry-pick", "side"]);
    lab.write("a.txt", "picked\n");
    lab.act(stage(paths(["a.txt"]))).await;
    let continued = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::CherryPick,
        })
        .await;
    assert!(continued.ok, "{}", continued.output);
    let repo = repo_of(&continued);
    assert_eq!(repo.operation, None);
    assert_eq!(repo.commits[0].subject, "side");
    assert_eq!(repo.commits[1].subject, "main");
}

#[tokio::test]
async fn continues_and_aborts_a_revert() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "one\n");
    lab.git(&["commit", "-qam", "one"]);
    lab.write("a.txt", "two\n");
    lab.git(&["commit", "-qam", "two"]);
    let _ = lab
        .scratch
        .try_git(&lab.repo_dir, &["revert", "--no-edit", "HEAD~1"]);
    let before = lab.read().await;
    assert_eq!(before.operation, Some(GitOperation::Revert));
    let aborted = lab
        .act(SourceControlAction::Abort {
            operation: GitOperation::Revert,
        })
        .await;
    assert!(aborted.ok, "{}", aborted.output);
    assert_eq!(repo_of(&aborted).operation, None);

    let _ = lab
        .scratch
        .try_git(&lab.repo_dir, &["revert", "--no-edit", "HEAD~1"]);
    lab.write("a.txt", "two without one\n");
    lab.act(stage(paths(["a.txt"]))).await;
    let continued = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::Revert,
        })
        .await;
    assert!(continued.ok, "{}", continued.output);
    let repo = repo_of(&continued);
    assert_eq!(repo.operation, None);
    assert_eq!(repo.commits[0].subject, "Revert \"one\"");
}

#[tokio::test]
async fn ends_a_bisect_with_a_reset() {
    let Some(lab) = Lab::new() else {
        return;
    };
    lab.write("a.txt", "one\n");
    lab.git(&["commit", "-qam", "one"]);
    lab.write("a.txt", "two\n");
    lab.git(&["commit", "-qam", "two"]);
    lab.git(&["bisect", "start"]);
    lab.git(&["bisect", "bad"]);
    lab.git(&["bisect", "good", "HEAD~2"]);
    let before = lab.read().await;
    assert_eq!(before.operation, Some(GitOperation::Bisect));
    let continued = lab
        .act(SourceControlAction::Continue {
            operation: GitOperation::Bisect,
        })
        .await;
    assert!(!continued.ok);
    assert_eq!(continued.output, "A bisect is finished with Reset.");
    let reset = lab
        .act(SourceControlAction::Abort {
            operation: GitOperation::Bisect,
        })
        .await;
    assert!(reset.ok, "{}", reset.output);
    let repo = repo_of(&reset);
    assert_eq!(repo.operation, None);
    assert_eq!(repo.head.branch.as_deref(), Some("main"));
}

#[tokio::test]
async fn acts_only_on_the_top_of_a_repository_it_was_given() {
    let Some(lab) = Lab::new() else {
        return;
    };
    std::fs::create_dir_all(lab.repo_dir.join("nested")).expect("folder");
    lab.write("new.txt", "kept\n");
    let result = lab
        .act_in(
            &lab.repo_dir.join("nested"),
            discard(paths([]), GitPaths::All),
        )
        .await;
    assert!(!result.ok);
    assert_eq!(result.output, "The repository is no longer there.");
    assert!(lab.repo_dir.join("new.txt").exists());
}

#[tokio::test]
async fn unstages_before_the_first_commit() {
    let Some(scratch) = Scratch::new() else {
        return;
    };
    let fresh = scratch.tmp.join("fresh");
    std::fs::create_dir_all(&fresh).expect("folder");
    scratch.git(&fresh, &["init", "-q", "-b", "main"]);
    write(fresh.join("one.txt"), "1\n");
    write(fresh.join("two.txt"), "2\n");
    scratch.git(&fresh, &["add", "."]);
    let result = scratch
        .sc
        .action(
            &LOCAL,
            &text(&fresh),
            &unstage(paths(["one.txt"])),
            &[text(&fresh)],
        )
        .await
        .expect("ran");
    assert!(result.ok, "{}", result.output);
    assert_eq!(
        areas(&repo_of(&result)),
        ["staged added two.txt", "untracked untracked one.txt"]
    );
    let all = scratch
        .sc
        .action(
            &LOCAL,
            &text(&fresh),
            &unstage(GitPaths::All),
            &[text(&fresh)],
        )
        .await
        .expect("ran");
    assert!(all.ok, "{}", all.output);
    assert_eq!(
        areas(&repo_of(&all)),
        ["untracked untracked one.txt", "untracked untracked two.txt"]
    );
}

#[tokio::test]
async fn keeps_the_last_lines_of_what_an_action_printed() {
    let Some(lab) = Lab::new() else {
        return;
    };
    // A hook that says a lot before it refuses the commit.
    let hook = lab.repo_dir.join(".git/hooks/pre-commit");
    write(
        hook.clone(),
        "#!/bin/sh\ni=0\nwhile [ $i -lt 300 ]; do echo \"line $i\"; i=$((i + 1)); done\necho refused >&2\nexit 1\n",
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    lab.write("a.txt", "hooked\n");
    let result = lab.act(commit_all("refused by the hook")).await;
    assert!(!result.ok);
    let lines: Vec<&str> = result.output.split('\n').collect();
    assert_eq!(lines.len(), 200);
    assert_eq!(lines[0], "line 101");
    assert_eq!(lines[199], "refused");
    // Nothing was committed, and the change was staged by `all`.
    assert_eq!(areas(&repo_of(&result)), ["staged modified a.txt"]);
}

// --- how scripts run -------------------------------------------------------------------------

#[tokio::test]
async fn stops_a_script_that_takes_too_long_and_keeps_what_it_printed() {
    if cfg!(windows) {
        return;
    }
    let started = Instant::now();
    let output = run_local_script(
        None,
        "printf 'before\\n'; sleep 20; printf 'after\\n'".into(),
        1024,
        Some(Duration::from_millis(400)),
    )
    .await
    .expect("ran");
    assert_eq!(output, b"before\n");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn stops_a_script_that_prints_too_much() {
    if cfg!(windows) {
        return;
    }
    let started = Instant::now();
    let output = run_local_script(
        None,
        "while :; do printf '%s\\n' 0123456789012345678901234567890123456789; done".into(),
        4096,
        Some(Duration::from_secs(15)),
    )
    .await
    .expect("ran");
    assert!(output.len() >= 4096);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn keeps_the_variables_that_name_a_repository_out_of_a_local_script() {
    if cfg!(windows) {
        return;
    }
    let env: HashMap<String, String> = [
        ("PATH", std::env::var("PATH").unwrap_or_default()),
        ("GIT_DIR", "/nowhere/.git".to_string()),
        ("GIT_WORK_TREE", "/nowhere".to_string()),
        ("GIT_INDEX_FILE", "/nowhere/index".to_string()),
        ("KEPT", "yes".to_string()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect();
    let output = run_local_script(
        Some(env),
        "printf '%s|%s|%s|%s' \"$GIT_DIR\" \"$GIT_WORK_TREE\" \"$GIT_INDEX_FILE\" \"$KEPT\"".into(),
        1024,
        None,
    )
    .await
    .expect("ran");
    assert_eq!(output, b"|||yes");
}

/// A local runner that counts its runs and answers after a moment.
fn counting_runner(runs: Arc<AtomicUsize>, answer: &'static str) -> ScriptRunner {
    Arc::new(move |_, _, _| {
        let runs = runs.clone();
        Box::pin(async move {
            runs.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            Ok(answer.as_bytes().to_vec())
        })
    })
}

#[tokio::test]
async fn runs_the_same_reading_once_for_everyone_asking_at_the_same_moment() {
    let runs = Arc::new(AtomicUsize::new(0));
    let sc = SourceControl::with_runners(
        Arc::new(NoHosts),
        counting_runner(runs.clone(), "\n@@muxus-git:begin\n\n@@muxus-git:no-git\n"),
        refuse_wsl(),
    );
    let folders = ["/srv/app".to_string()];
    let other = ["/srv/other".to_string()];
    let (one, two, three, changes) = tokio::join!(
        sc.status(&LOCAL, &folders, false),
        sc.status(&LOCAL, &folders, false),
        sc.status(&LOCAL, &other, false),
        sc.status(&LOCAL, &folders, true),
    );
    for status in [one, two, three, changes] {
        assert_eq!(status, Ok(SourceControlStatusResponse::NoGit));
    }
    // Two of the four asked the same thing.
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    // Once it has answered, the next one asks again.
    assert_eq!(
        sc.status(&LOCAL, &folders, false).await,
        Ok(SourceControlStatusResponse::NoGit)
    );
    assert_eq!(runs.load(Ordering::SeqCst), 4);
}

#[tokio::test]
async fn runs_the_actions_on_one_repository_one_after_the_other() {
    let running = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let scripts = Arc::new(Mutex::new(Vec::<(String, Option<Duration>)>::new()));
    let runner: ScriptRunner = {
        let (running, most, scripts) = (running.clone(), most.clone(), scripts.clone());
        Arc::new(move |script, _, timeout| {
            let (running, most, scripts) = (running.clone(), most.clone(), scripts.clone());
            Box::pin(async move {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                scripts.lock().expect("lock").push((script, timeout));
                tokio::time::sleep(Duration::from_millis(40)).await;
                running.fetch_sub(1, Ordering::SeqCst);
                Ok(b"\n@@muxus-git:begin\n\n@@muxus-git:action-exit\n0\n\n@@muxus-git:action-output\n|\n\n@@muxus-git:end\n".to_vec())
            })
        })
    };
    let sc = SourceControl::with_runners(Arc::new(NoHosts), runner, refuse_wsl());
    let fetch = SourceControlAction::Fetch;
    let stage_all = stage(GitPaths::All);
    let (one, two, three) = tokio::join!(
        sc.action(&LOCAL, "/srv/app", &stage_all, &[]),
        sc.action(&LOCAL, "/srv/app", &fetch, &[]),
        sc.action(&LOCAL, "/srv/app", &stage_all, &[]),
    );
    for result in [one, two, three] {
        assert!(result.expect("ran").ok);
    }
    assert_eq!(most.load(Ordering::SeqCst), 1);
    {
        let scripts = scripts.lock().expect("lock");
        // In the order they were asked for; what goes over the network gets longer.
        let asked: Vec<(bool, Option<Duration>)> = scripts
            .iter()
            .map(|(script, timeout)| (script.contains("g fetch"), *timeout))
            .collect();
        assert_eq!(
            asked,
            [
                (false, Some(super::ACTION_TIMEOUT)),
                (true, Some(super::SLOW_ACTION_TIMEOUT)),
                (false, Some(super::ACTION_TIMEOUT)),
            ]
        );
    }
    assert!(sc.state.queues.lock().expect("lock").is_empty());
    assert!(sc.state.in_flight.lock().expect("lock").is_empty());
    // Another repository does not wait.
    most.store(0, Ordering::SeqCst);
    let (_, _) = tokio::join!(
        sc.action(&LOCAL, "/srv/app", &stage_all, &[]),
        sc.action(&LOCAL, "/srv/other", &stage_all, &[]),
    );
    assert_eq!(most.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn words_an_action_that_did_not_finish() {
    let runner: ScriptRunner =
        Arc::new(|_, _, _| Box::pin(async { Ok(b"\n@@muxus-git:begin\n".to_vec()) }));
    let sc = SourceControl::with_runners(Arc::new(NoHosts), runner, refuse_wsl());
    let pushed = sc
        .action(
            &LOCAL,
            "/srv/app",
            &SourceControlAction::Push { remote: None },
            &[],
        )
        .await
        .expect("ran");
    assert_eq!(
        pushed,
        SourceControlActionResponse {
            ok: false,
            output: "git did not finish within 5 minutes. It may still be running on the host."
                .into(),
            status: None,
        }
    );
    let staged = sc
        .action(&LOCAL, "/srv/app", &stage(GitPaths::All), &[])
        .await
        .expect("ran");
    assert_eq!(
        staged.output,
        "git did not finish within a minute. It may still be running on the host."
    );
}

#[test]
fn writes_an_action_script_that_reads_the_folders_after() {
    let script = git_action_script(
        "/srv/my app",
        &SourceControlAction::Fetch,
        &["/srv/my app".to_string(), "/srv/other".to_string()],
    );
    assert!(script.contains("GIT_EDITOR=:"));
    assert!(script.contains(
        "cd '/srv/my app' 2>/dev/null && [ \"$(g rev-parse --show-toplevel 2>/dev/null)\" = '/srv/my app' ] || { mxg action-gone; exit 0; }"
    ));
    assert!(script.contains("out=$( { g fetch\n} </dev/null 2>&1 )"));
    assert!(script.contains("tail -n 200 | sed 's/^/|/'"));
    assert!(script.ends_with("mxg_folder '/srv/my app'\nmxg_folder /srv/other\nmxg end\n"));
}

// --- source control in WSL -------------------------------------------------------------------

const WSL_FOLDER: &str = "\\\\wsl.localhost\\Ubuntu\\home\\me\\lab";

struct Wsl {
    running: Option<bool>,
}

#[async_trait]
impl SourceControlSources for Wsl {
    fn acquire(&self, _conn_id: &str) -> Option<Box<dyn RemoteHost>> {
        None
    }

    async fn wsl_running(&self, _distribution: &str) -> Option<bool> {
        self.running
    }
}

#[tokio::test]
async fn runs_the_git_of_the_distribution_a_folder_is_in() {
    let scripts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = scripts.clone();
    let run_wsl: WslScriptRunner = Arc::new(move |distribution, script, _, _| {
        seen.lock()
            .expect("lock")
            .push(format!("{distribution}\n{script}"));
        Box::pin(async {
            let output: String = [
                "begin",
                "folder\n/home/me/lab",
                "repo\n/home/me",
                "folder-error\nfatal: refused",
            ]
            .iter()
            .map(|section| format!("\n@@muxus-git:{section}\n"))
            .collect();
            Ok(output.into_bytes())
        })
    });
    let sc = SourceControl::with_runners(Arc::new(Wsl { running: None }), refuse(), run_wsl);
    // Answered with the paths this computer knows them by.
    let status = sc
        .status(&LOCAL, &[WSL_FOLDER.to_string()], false)
        .await
        .expect("status");
    let SourceControlStatusResponse::Ok {
        repositories,
        problems,
        ..
    } = status
    else {
        panic!("unexpected status {status:?}");
    };
    assert_eq!(repositories.len(), 1);
    assert_eq!(repositories[0].root, "//wsl.localhost/Ubuntu/home/me");
    assert_eq!(repositories[0].folders, [WSL_FOLDER]);
    assert_eq!(
        problems,
        [GitFolderProblem {
            folder: WSL_FOLDER.into(),
            message: "refused".into(),
        }]
    );
    let _ = sc
        .file(
            &LOCAL,
            "//wsl.localhost/Ubuntu/home/me/lab",
            "a.txt",
            &GitFileVersion::Worktree,
        )
        .await;
    let scripts = scripts.lock().expect("lock");
    assert_eq!(scripts.len(), 2);
    for script in scripts.iter() {
        assert!(script.starts_with("Ubuntu\n"));
        assert!(script.contains("/home/me/lab"));
        assert!(!script.contains("wsl.localhost"));
    }
}

#[tokio::test]
async fn does_not_start_a_stopped_distribution_to_read_git() {
    let sc = SourceControl::with_runners(
        Arc::new(Wsl {
            running: Some(false),
        }),
        refuse(),
        refuse_wsl(),
    );
    assert_eq!(
        sc.status(&LOCAL, &[WSL_FOLDER.to_string()], false).await,
        Ok(SourceControlStatusResponse::Unsupported {
            message: "The WSL distribution “Ubuntu” is stopped.".into(),
        })
    );
    // Nor to act in it; the view keeps what it last read.
    assert_eq!(
        sc.action(&LOCAL, WSL_FOLDER, &SourceControlAction::Fetch, &[])
            .await,
        Ok(SourceControlActionResponse {
            ok: false,
            output: "The WSL distribution “Ubuntu” is stopped.".into(),
            status: None,
        })
    );
}

#[tokio::test]
async fn reads_a_drive_and_a_distribution_side_by_side_and_acts_in_the_distribution() {
    let wsl_scripts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = wsl_scripts.clone();
    let run_wsl: WslScriptRunner = Arc::new(move |_, script, _, _| {
        seen.lock().expect("lock").push(script.clone());
        Box::pin(async move {
            let mut output =
                String::from("\n@@muxus-git:begin\n\n@@muxus-git:version\ngit version 2.43.0\n");
            if script.contains("action-exit") {
                output
                    .push_str("\n@@muxus-git:action-exit\n0\n\n@@muxus-git:action-output\n|done\n");
            }
            output.push_str("\n@@muxus-git:folder\n/home/me/lab\n\n@@muxus-git:folder-root\n/home/me/lab\n\n@@muxus-git:repo\n/home/me/lab\n\n@@muxus-git:end\n");
            Ok(output.into_bytes())
        })
    });
    let run_local: ScriptRunner = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(b"\n@@muxus-git:begin\n\n@@muxus-git:version\ngit version 2.39.5.windows.1\n\n@@muxus-git:folder\nC:/work/app\n\n@@muxus-git:folder-root\nC:/work/app\n\n@@muxus-git:repo\nC:/work/app\n\n@@muxus-git:end\n".to_vec())
        })
    });
    let sc = SourceControl::with_runners(
        Arc::new(Wsl {
            running: Some(true),
        }),
        run_local,
        run_wsl,
    );
    let folders = ["C:/work/app".to_string(), WSL_FOLDER.to_string()];
    let status = sc.status(&LOCAL, &folders, false).await.expect("status");
    let SourceControlStatusResponse::Ok {
        git_version,
        repositories,
        ..
    } = &status
    else {
        panic!("unexpected status {status:?}");
    };
    // The first place that answered names the git.
    assert_eq!(git_version.as_deref(), Some("2.39.5.windows.1"));
    let roots: Vec<&str> = repositories
        .iter()
        .map(|repository| repository.root.as_str())
        .collect();
    assert_eq!(roots, ["C:/work/app", "//wsl.localhost/Ubuntu/home/me/lab"]);
    assert_eq!(repositories[1].folders, [WSL_FOLDER]);

    wsl_scripts.lock().expect("lock").clear();
    let result = sc
        .action(
            &LOCAL,
            "//wsl.localhost/Ubuntu/home/me/lab",
            &SourceControlAction::Fetch,
            &folders,
        )
        .await
        .expect("ran");
    assert!(result.ok);
    assert_eq!(result.output, "done");
    // The folders are read again as this computer knows them, the drive's too.
    assert_eq!(result.status, Some(status));
    let wsl_scripts = wsl_scripts.lock().expect("lock");
    assert_eq!(wsl_scripts.len(), 2);
    assert!(wsl_scripts[0].contains("cd /home/me/lab 2>/dev/null && ["));
    assert!(wsl_scripts[0].ends_with("mxg_folder /home/me/lab\nmxg end\n"));
    assert!(!wsl_scripts[0].contains("C:/work/app"));
}

#[test]
fn reads_what_wsl_says_is_running() {
    let utf16: Vec<u8> = "\u{feff}Ubuntu\r\nDebian\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(decode_wsl_output(&utf16), "Ubuntu\r\nDebian\r\n");
    assert_eq!(decode_wsl_output(b"Ubuntu\n"), "Ubuntu\n");
    assert_eq!(
        parse_running_distributions("Ubuntu\r\n\r\n Debian-12 \r\n"),
        ["ubuntu", "debian-12"]
    );
}

#[test]
fn finds_the_sh_git_for_windows_brings() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| value.to_string())
        }
    };
    assert_eq!(
        win32_join(&["C:\\Program Files\\Git\\cmd", "..", "bin", "sh.exe"]),
        "C:\\Program Files\\Git\\bin\\sh.exe"
    );
    assert_eq!(
        win32_join(&["C:\\Git\\mingw64\\bin", "..", "..", "bin", "sh.exe"]),
        "C:\\Git\\bin\\sh.exe"
    );
    assert_eq!(win32_join(&["C:/Tools/", "git.exe"]), "C:\\Tools\\git.exe");
    // Beside the git.exe on the PATH.
    let on_path = windows_git_shell(
        env(&[("PATH", "C:\\Windows;C:\\Program Files\\Git\\cmd;")]),
        |path| {
            matches!(
                path,
                "C:\\Program Files\\Git\\cmd\\git.exe" | "C:\\Program Files\\Git\\bin\\sh.exe"
            )
        },
    );
    assert_eq!(
        on_path.as_deref(),
        Some("C:\\Program Files\\Git\\bin\\sh.exe")
    );
    // From mingw64\bin, two folders up.
    let mingw = windows_git_shell(env(&[("PATH", "D:\\Git\\mingw64\\bin")]), |path| {
        matches!(
            path,
            "D:\\Git\\mingw64\\bin\\git.exe" | "D:\\Git\\bin\\sh.exe"
        )
    });
    assert_eq!(mingw.as_deref(), Some("D:\\Git\\bin\\sh.exe"));
    // In its usual install folders, with no git on the PATH.
    let installed = windows_git_shell(
        env(&[
            ("PATH", "C:\\Windows"),
            ("ProgramFiles", "C:\\Program Files"),
            ("LOCALAPPDATA", "C:\\Users\\me\\AppData\\Local"),
        ]),
        |path| path == "C:\\Users\\me\\AppData\\Local\\Programs\\Git\\bin\\sh.exe",
    );
    assert_eq!(
        installed.as_deref(),
        Some("C:\\Users\\me\\AppData\\Local\\Programs\\Git\\bin\\sh.exe")
    );
    assert_eq!(windows_git_shell(env(&[]), |_| false), None);
}

// --- source control over SSH -----------------------------------------------------------------

/// A host that says whether it runs commands, and tells when its lease is let go.
struct FakeHost {
    runs: bool,
    released: Arc<AtomicBool>,
    remote: Option<Arc<FakeRemote>>,
}

impl Drop for FakeHost {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl RemoteHost for FakeHost {
    async fn runs_commands(&self) -> Result<bool, String> {
        Ok(self.runs)
    }

    async fn run_script(
        &self,
        script: &str,
        max_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, String> {
        match &self.remote {
            Some(remote) => run_remote_script(remote.as_ref(), script, max_bytes, timeout).await,
            None => Err("Unable to exec".into()),
        }
    }
}

/// An exec channel that remembers what it was asked and answers like a host without git.
#[derive(Default)]
struct FakeRemote {
    command: Mutex<String>,
    fed: Mutex<String>,
}

#[async_trait]
impl RemoteCommand for FakeRemote {
    async fn exec(
        &self,
        command: &str,
        stdin: Vec<u8>,
    ) -> Result<Box<dyn AsyncRead + Send + Unpin>, String> {
        *self.command.lock().expect("lock") = command.to_string();
        *self.fed.lock().expect("lock") = String::from_utf8_lossy(&stdin).into_owned();
        Ok(Box::new(std::io::Cursor::new(
            b"banner\n\n@@muxus-git:begin\n\n@@muxus-git:no-git\n".to_vec(),
        )))
    }
}

struct OneHost {
    runs: bool,
    released: Arc<AtomicBool>,
    remote: Option<Arc<FakeRemote>>,
}

#[async_trait]
impl SourceControlSources for OneHost {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn RemoteHost>> {
        (conn_id == "abc").then(|| {
            Box::new(FakeHost {
                runs: self.runs,
                released: self.released.clone(),
                remote: self.remote.clone(),
            }) as Box<dyn RemoteHost>
        })
    }
}

#[tokio::test]
async fn leaves_a_host_alone_whose_shell_never_ran_a_command() {
    let released = Arc::new(AtomicBool::new(false));
    let sc = SourceControl::with_runners(
        Arc::new(OneHost {
            runs: false,
            released: released.clone(),
            remote: None,
        }),
        refuse(),
        refuse_wsl(),
    );
    let target = SourceControlTarget::ssh("abc");
    assert_eq!(
        sc.status(&target, &["/home".to_string()], false).await,
        Ok(SourceControlStatusResponse::Unsupported {
            message: "The host runs no shell commands for Muxus.".into(),
        })
    );
    assert!(released.load(Ordering::SeqCst));
    // An action says the same and leaves what was read as it is.
    assert_eq!(
        sc.action(&target, "/home", &SourceControlAction::Fetch, &[])
            .await,
        Ok(SourceControlActionResponse {
            ok: false,
            output: "The host runs no shell commands for Muxus.".into(),
            status: None,
        })
    );
    // A file or a commit has no such answer to give.
    let file = sc
        .file(&target, "/home", "a.txt", &GitFileVersion::Worktree)
        .await
        .expect_err("not asked");
    assert_eq!(
        (file.status, file.message.as_str()),
        (500, "The host runs no shell commands for Muxus.")
    );
}

#[tokio::test]
async fn feeds_the_script_to_sh_over_an_exec_channel() {
    let remote = Arc::new(FakeRemote::default());
    let released = Arc::new(AtomicBool::new(false));
    let sc = SourceControl::with_runners(
        Arc::new(OneHost {
            runs: true,
            released: released.clone(),
            remote: Some(remote.clone()),
        }),
        refuse(),
        refuse_wsl(),
    );
    assert_eq!(
        sc.status(
            &SourceControlTarget::ssh("abc"),
            &["/srv/app".to_string()],
            false
        )
        .await,
        Ok(SourceControlStatusResponse::NoGit)
    );
    assert_eq!(*remote.command.lock().expect("lock"), "sh -s");
    assert!(
        remote
            .fed
            .lock()
            .expect("lock")
            .contains("mxg_folder /srv/app")
    );
    assert!(released.load(Ordering::SeqCst));
}

#[tokio::test]
async fn answers_for_a_connection_that_is_gone_or_refuses_the_channel() {
    let released = Arc::new(AtomicBool::new(false));
    let sc = SourceControl::with_runners(
        Arc::new(OneHost {
            runs: true,
            released: released.clone(),
            remote: None,
        }),
        refuse(),
        refuse_wsl(),
    );
    let gone = sc
        .status(
            &SourceControlTarget::ssh("other"),
            &["/srv/app".to_string()],
            false,
        )
        .await
        .expect_err("gone");
    assert_eq!(
        (gone.status, gone.message.as_str()),
        (404, "connection not found")
    );
    let refused = sc
        .status(
            &SourceControlTarget::ssh("abc"),
            &["/srv/app".to_string()],
            false,
        )
        .await
        .expect_err("refused");
    assert_eq!(
        (refused.status, refused.message.as_str()),
        (500, "Unable to exec")
    );
    assert!(released.load(Ordering::SeqCst));
}

// --- what the TypeScript writes and reads ----------------------------------------------------

/// `tests/fixtures/source-control/golden.json`, written by `generate.mts` beside it from the
/// TypeScript of v0.18.0.
fn golden() -> serde_json::Value {
    serde_json::from_str(include_str!(
        "../../tests/fixtures/source-control/golden.json"
    ))
    .expect("golden cases")
}

fn cases<'a>(golden: &'a serde_json::Value, name: &str) -> &'a Vec<serde_json::Value> {
    let cases = golden[name].as_array().expect("cases");
    assert!(!cases.is_empty(), "{name}");
    cases
}

fn string(value: &serde_json::Value) -> &str {
    value.as_str().expect("a string")
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| string(item).to_string())
        .collect()
}

fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("json")
}

/// A result the TypeScript returned (`ok`) or threw (`error`).
fn attempted<T: serde::Serialize>(result: Result<T, String>) -> serde_json::Value {
    match result {
        Ok(value) => serde_json::json!({ "ok": json(&value) }),
        Err(error) => serde_json::json!({ "error": error }),
    }
}

#[test]
fn writes_the_scripts_the_typescript_writes() {
    let golden = golden();
    assert_eq!(
        golden["limits"],
        serde_json::json!({
            "maxListedChanges": super::git_script::MAX_LISTED_CHANGES,
            "maxCountedChanges": super::git_script::MAX_COUNTED_CHANGES,
            "maxChildRepositories": super::git_script::MAX_CHILD_REPOSITORIES,
        })
    );
    for case in cases(&golden, "statusScripts") {
        let folders = strings(&case["folders"]);
        let only_changes = case["changesOnly"].as_bool().expect("a flag");
        assert_eq!(
            git_status_script(&folders, only_changes),
            string(&case["script"]),
            "{folders:?} {only_changes}"
        );
    }
    for case in cases(&golden, "actionCommands") {
        let action: SourceControlAction =
            serde_json::from_value(case["action"].clone()).expect("an action");
        assert_eq!(
            action_commands(&action),
            string(&case["commands"]),
            "{action:?}"
        );
    }
    for case in cases(&golden, "actionScripts") {
        let action: SourceControlAction =
            serde_json::from_value(case["action"].clone()).expect("an action");
        assert_eq!(
            git_action_script(string(&case["root"]), &action, &strings(&case["folders"])),
            string(&case["script"]),
            "{action:?}"
        );
    }
    for case in cases(&golden, "fileScripts") {
        let version: GitFileVersion =
            serde_json::from_value(case["version"].clone()).expect("a version");
        assert_eq!(
            git_file_script(string(&case["root"]), string(&case["path"]), &version),
            string(&case["script"]),
            "{version:?}"
        );
    }
    for case in cases(&golden, "commitScripts") {
        assert_eq!(
            git_commit_script(string(&case["root"]), string(&case["hash"])),
            string(&case["script"])
        );
    }
}

#[test]
fn reads_what_git_printed_as_the_typescript_does() {
    use base64::Engine;

    let golden = golden();
    for (index, case) in cases(&golden, "statuses").iter().enumerate() {
        assert_eq!(
            json(&parse_git_status(string(&case["output"]))),
            case["status"],
            "status {index}"
        );
    }
    for (index, case) in cases(&golden, "actionResults").iter().enumerate() {
        assert_eq!(
            json(&parse_git_action(
                string(&case["output"]),
                string(&case["timeoutMessage"])
            )),
            case["result"],
            "action {index}"
        );
    }
    for (index, case) in cases(&golden, "commits").iter().enumerate() {
        assert_eq!(
            attempted(parse_git_commit(
                string(&case["output"]),
                string(&case["hash"])
            )),
            case["result"],
            "commit {index}"
        );
    }
    for (index, case) in cases(&golden, "files").iter().enumerate() {
        let output = base64::engine::general_purpose::STANDARD
            .decode(string(&case["output"]))
            .expect("base64");
        assert_eq!(
            attempted(parse_git_file(&output)),
            case["result"],
            "file {index}"
        );
    }
    for case in cases(&golden, "quotedPaths") {
        assert_eq!(
            unquote_git_path(string(&case["quoted"])),
            string(&case["path"]),
            "{}",
            case["quoted"]
        );
    }
    for case in cases(&golden, "remoteUrls") {
        assert_eq!(
            redact_remote_url(string(&case["url"])),
            string(&case["shown"])
        );
    }
}
