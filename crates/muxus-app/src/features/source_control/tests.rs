//! `tests/unit/client/source-control.test.ts`, and the answers of the TypeScript itself to a
//! wider set of cases (`tests/fixtures/source-control/golden.json`, written by
//! `generate.mts` beside it from `client/src/source-control.ts` of v0.18.0).

use std::collections::HashSet;

use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitFileVersion, GitHead, GitOperation, GitPaths,
    GitRemote, GitRepository, SourceControlAction, SourceControlStatusResponse,
    SourceControlTarget,
};
use muxus_ui::theme::Status;
use serde_json::{Value, json};

use super::model::*;
use crate::model::SessionProfile;
use crate::state::tabs::TabStatus;

fn profile(value: Value) -> Option<SessionProfile> {
    serde_json::from_value(value).expect("a session profile")
}

fn local() -> Option<SessionProfile> {
    profile(json!({ "kind": "local" }))
}

fn web() -> Option<SessionProfile> {
    profile(json!({ "kind": "ssh", "target": "web-01" }))
}

fn tab(id: &str, profile: Option<SessionProfile>) -> ScopeTab {
    ScopeTab {
        id: id.into(),
        profile,
        conn_id: None,
        status: TabStatus::Connected,
        terminal_cwd: None,
        browsed: None,
        label: id.into(),
    }
}

fn no_host(_: &SessionProfile) -> Option<SourceControlHost> {
    None
}

// --- source control scopes -----------------------------------------------------------------

#[test]
fn reads_where_the_terminal_is_and_where_the_file_browser_is_each_once() {
    let scope = session_scope(
        &ScopeTab {
            conn_id: Some("conn1".into()),
            terminal_cwd: Some("/srv/app".into()),
            browsed: Some("/etc".into()),
            ..tab("a", web())
        },
        false,
        no_host,
    )
    .unwrap();
    assert_eq!(scope.key, "ssh:conn1");
    assert_eq!(scope.tab_id, "a");
    assert_eq!(scope.cwd.as_deref(), Some("/srv/app"));
    assert_eq!(scope.browsed.as_deref(), Some("/etc"));
    assert_eq!(scope.folders, ["/srv/app", "/etc"]);
    assert_eq!(
        scope.host,
        Some(SourceControlHost {
            key: "target:web-01".into(),
            label: "a".into(),
            choice: None,
            record: None,
        })
    );
    let same = session_scope(
        &ScopeTab {
            terminal_cwd: Some("/home/me".into()),
            browsed: Some("/home/me".into()),
            ..tab("b", local())
        },
        false,
        no_host,
    )
    .unwrap();
    assert_eq!(same.key, "local");
    assert_eq!(same.cwd.as_deref(), Some("/home/me"));
    assert_eq!(same.folders, ["/home/me"]);
    assert_eq!(same.browsed, None);
}

#[test]
fn keeps_a_session_whose_folder_is_not_known_yet_and_nothing_that_is_not_a_session() {
    let unknown = session_scope(&tab("a", local()), false, no_host).unwrap();
    assert!(unknown.folders.is_empty());
    let connecting = ScopeTab {
        conn_id: Some("conn1".into()),
        status: TabStatus::Connecting,
        terminal_cwd: Some("/srv".into()),
        ..tab("b", web())
    };
    assert_eq!(session_scope(&connecting, false, no_host), None);
    assert_eq!(session_scope(&tab("c", web()), false, no_host), None);
    let no_profile = ScopeTab {
        terminal_cwd: Some("/x".into()),
        ..tab("d", None)
    };
    assert_eq!(session_scope(&no_profile, false, no_host), None);
}

#[test]
fn follows_the_tab_in_front_and_keeps_the_last_session_while_something_else_is() {
    let tabs = [
        tab("one", local()),
        tab("two", local()),
        tab("rdp", profile(json!({ "kind": "rdp", "host": "desk" }))),
        ScopeTab {
            status: TabStatus::Closed,
            ..tab("down", web())
        },
    ];
    let followed =
        |active: Option<&str>, previous: Option<&str>| followed_session_id(&tabs, active, previous);
    assert_eq!(followed(Some("one"), None).as_deref(), Some("one"));
    assert_eq!(followed(Some("two"), Some("one")).as_deref(), Some("two"));
    assert_eq!(followed(Some("rdp"), Some("two")).as_deref(), Some("two"));
    assert_eq!(followed(Some("down"), Some("one")).as_deref(), Some("one"));
    assert_eq!(followed(Some("rdp"), Some("closed")), None);
    assert_eq!(followed(None, None), None);
}

#[test]
fn names_a_host_as_the_sidebar_does_so_turning_it_off_holds_across_connections() {
    let scope = session_scope(
        &ScopeTab {
            conn_id: Some("conn9".into()),
            terminal_cwd: Some("/srv".into()),
            ..tab("a", web())
        },
        false,
        |_| {
            Some(SourceControlHost {
                key: "alias:web-01".into(),
                label: "Web".into(),
                choice: None,
                record: Some(SourceControlHostRecord::Ssh {
                    alias: "web-01".into(),
                }),
            })
        },
    )
    .unwrap();
    assert_eq!(scope.host.unwrap().key, "alias:web-01");
}

#[test]
fn lets_the_hosts_own_choice_win_over_settings() {
    let none = HashSet::new();
    let host = |key: &str, record: bool, choice: Option<bool>| SourceControlHost {
        key: key.into(),
        label: key.into(),
        choice,
        record: record.then(|| SourceControlHostRecord::Ssh {
            alias: "web-01".into(),
        }),
    };
    assert!(scope_enabled(true, None, false, &none));
    assert!(scope_enabled(
        false,
        Some(&host("k", true, None)),
        true,
        &none
    ));
    assert!(!scope_enabled(
        false,
        Some(&host("k", true, Some(false))),
        true,
        &none
    ));
    assert!(scope_enabled(
        false,
        Some(&host("k", true, Some(true))),
        false,
        &none
    ));
    // An address typed has no record: the list in Settings turns it off.
    let typed = host("target:x", false, None);
    let off: HashSet<String> = ["target:x".to_owned()].into();
    assert!(!scope_enabled(false, Some(&typed), true, &off));
    assert!(!scope_enabled(false, Some(&typed), false, &none));
    assert!(scope_enabled(false, Some(&typed), true, &none));
}

#[test]
fn reads_a_windows_file_browser_folder_as_the_system_writes_it() {
    let scope = session_scope(
        &ScopeTab {
            browsed: Some("/C:/Users/me/repo".into()),
            ..tab("a", local())
        },
        true,
        no_host,
    )
    .unwrap();
    assert_eq!(scope.folders, ["C:\\Users\\me\\repo"]);
}

// --- changes -------------------------------------------------------------------------------

fn change() -> GitFileChange {
    GitFileChange::new("src/a.ts", GitChangeArea::Unstaged, GitChangeKind::Modified)
}

fn at(path: &str, area: GitChangeArea, kind: GitChangeKind) -> GitFileChange {
    GitFileChange::new(path, area, kind)
}

fn counted(change: GitFileChange, additions: u32, deletions: u32) -> GitFileChange {
    GitFileChange {
        additions: Some(additions),
        deletions: Some(deletions),
        ..change
    }
}

fn repo(root: &str, changes: Vec<GitFileChange>) -> GitRepository {
    GitRepository {
        root: root.into(),
        folders: vec![root.into()],
        changes,
        ..GitRepository::default()
    }
}

fn ok(repositories: Vec<GitRepository>) -> SourceControlStatusResponse {
    SourceControlStatusResponse::Ok {
        git_version: None,
        repositories,
        problems: Vec::new(),
    }
}

#[test]
fn counts_each_file_once_per_repository_but_totals_both_diffs_for_a_partially_staged_file() {
    let repositories = vec![
        repo(
            "/one",
            vec![
                counted(
                    at("src/a.ts", GitChangeArea::Staged, GitChangeKind::Modified),
                    3,
                    1,
                ),
                counted(change(), 2, 0),
                GitFileChange {
                    binary: true,
                    ..at(
                        "image.png",
                        GitChangeArea::Unstaged,
                        GitChangeKind::Modified,
                    )
                },
            ],
        ),
        repo(
            "/two",
            vec![
                counted(
                    at("src/a.ts", GitChangeArea::Unstaged, GitChangeKind::Deleted),
                    0,
                    4,
                ),
                at(
                    "new.txt",
                    GitChangeArea::Untracked,
                    GitChangeKind::Untracked,
                ),
            ],
        ),
    ];
    let totals: Vec<_> = repositories
        .iter()
        .map(|repo| line_totals(&repo.changes))
        .collect();
    assert_eq!(source_control_count(&ok(repositories)), 4);
    assert_eq!(
        totals,
        [
            Some(LineTotals {
                additions: 5,
                deletions: 1
            }),
            Some(LineTotals {
                additions: 0,
                deletions: 4
            }),
        ]
    );
}

#[test]
fn keeps_the_badge_without_reporting_made_up_line_counts_when_git_has_none() {
    let repository = repo(
        "/one",
        vec![
            GitFileChange {
                binary: true,
                ..at("bin", GitChangeArea::Unstaged, GitChangeKind::Modified)
            },
            at("new/", GitChangeArea::Untracked, GitChangeKind::Untracked),
            at("merge", GitChangeArea::Conflict, GitChangeKind::Conflict),
        ],
    );
    assert_eq!(line_totals(&repository.changes), None);
    assert_eq!(source_control_count(&ok(vec![repository])), 3);
    let only_added = GitFileChange {
        additions: Some(3),
        ..change()
    };
    assert_eq!(
        line_totals(&[only_added]),
        Some(LineTotals {
            additions: 3,
            deletions: 0
        })
    );
}

#[test]
fn has_no_badge_or_totals_for_a_clean_or_unavailable_repository() {
    let clean = repo("/clean", Vec::new());
    assert_eq!(line_totals(&clean.changes), None);
    assert_eq!(source_control_count(&ok(vec![clean])), 0);
    assert_eq!(source_control_count(&SourceControlStatusResponse::NoGit), 0);
    assert_eq!(
        source_control_count(&SourceControlStatusResponse::Unsupported {
            message: "No shell".into()
        }),
        0
    );
}

#[test]
fn groups_conflicts_staged_and_other_changes_sorted_by_path() {
    let groups = change_groups(&[
        at("z.txt", GitChangeArea::Untracked, GitChangeKind::Untracked),
        at("b.txt", GitChangeArea::Unstaged, GitChangeKind::Modified),
        at("a.txt", GitChangeArea::Staged, GitChangeKind::Modified),
        at("c.txt", GitChangeArea::Conflict, GitChangeKind::Conflict),
    ]);
    let listed: Vec<(ChangeGroupId, Vec<&str>)> = groups
        .iter()
        .map(|group| {
            (
                group.id,
                group.changes.iter().map(|c| c.path.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (ChangeGroupId::Conflict, vec!["c.txt"]),
            (ChangeGroupId::Staged, vec!["a.txt"]),
            (ChangeGroupId::Changes, vec!["b.txt", "z.txt"]),
        ]
    );
}

fn versions(request: &DiffRequest) -> (Option<GitFileVersion>, Option<GitFileVersion>) {
    (
        request.original.as_ref().map(|side| side.version.clone()),
        request.modified.as_ref().map(|side| side.version.clone()),
    )
}

#[test]
fn compares_each_area_with_the_version_before_it() {
    let staged = at("src/a.ts", GitChangeArea::Staged, GitChangeKind::Modified);
    assert_eq!(
        versions(&working_diff(&staged)),
        (Some(GitFileVersion::head()), Some(GitFileVersion::index()))
    );
    assert_eq!(
        versions(&working_diff(&change())),
        (
            Some(GitFileVersion::index()),
            Some(GitFileVersion::Worktree)
        )
    );
    let untracked = at(
        "src/a.ts",
        GitChangeArea::Untracked,
        GitChangeKind::Untracked,
    );
    assert_eq!(working_diff(&untracked).original, None);
    let deleted = at("src/a.ts", GitChangeArea::Unstaged, GitChangeKind::Deleted);
    assert_eq!(working_diff(&deleted).modified, None);
    let renamed = GitFileChange {
        orig_path: Some("a.ts".into()),
        ..at("b.ts", GitChangeArea::Staged, GitChangeKind::Renamed)
    };
    let request = working_diff(&renamed);
    assert_eq!(request.original.unwrap().path, "a.ts");
    assert_eq!(request.modified.unwrap().path, "b.ts");
}

#[test]
fn compares_a_commit_with_its_first_parent_and_a_root_commit_with_nothing() {
    assert_eq!(
        versions(&commit_diff(&change(), "abcdef1234", Some("1234567890"))),
        (
            Some(GitFileVersion::rev("1234567890")),
            Some(GitFileVersion::rev("abcdef1234"))
        )
    );
    assert_eq!(commit_diff(&change(), "abcdef1234", None).original, None);
}

#[test]
fn splits_paths_and_joins_them_to_the_root() {
    let split = |path: &str| {
        let parts = split_change_path(path);
        (parts.name, parts.dir)
    };
    assert_eq!(split("src/deep/a.ts"), ("a.ts".into(), "src/deep".into()));
    assert_eq!(split("build/"), ("build/".into(), String::new()));
    assert_eq!(
        repository_file_path("/srv/app", "src/a.ts", false),
        "/srv/app/src/a.ts"
    );
    assert_eq!(
        repository_file_path("C:/repo", "src/a.ts", true),
        "C:\\repo\\src\\a.ts"
    );
}

#[test]
fn says_how_long_ago_a_commit_was_made() {
    // Date.UTC(2026, 0, 10)
    let now = 1_768_003_200_000;
    assert_eq!(commit_age_in("en-US", now / 1000 - 30, now), "now");
    assert_eq!(
        commit_age_in("en-US", now / 1000 - 2 * 3600, now),
        "2 hr. ago"
    );
    // In the locale of the system, as the page formats it: German says it in German.
    assert_eq!(commit_age_in("de", now / 1000 - 30, now), "now");
    assert_eq!(
        commit_age_in("de", now / 1000 - 2 * 3600, now),
        "vor 2 Std."
    );
    assert_eq!(
        commit_age_in("de", now / 1000 - 2 * 24 * 3600, now),
        "vorgestern"
    );
    // A commit of the year 1 was made two thousand years ago.
    let year_one = -62_135_596_800;
    assert_eq!(commit_age_in("en-US", year_one, now), "2,026 yr. ago");
    assert_eq!(commit_age_in("de", year_one, now), "vor 2.026 Jahren");
    assert_eq!(commit_age_in("es", year_one, now), "hace 2026 a");
    // And one of the time to come was made now.
    assert_eq!(commit_age_in("de", now / 1000 + 3600, now), "now");
    assert_eq!(
        commit_age(now / 1000 - 30, now),
        commit_age_in(super::app_locale::system(), now / 1000 - 30, now)
    );
}

// --- remotes -------------------------------------------------------------------------------

fn remote(name: &str, url: &str) -> GitRemote {
    GitRemote {
        name: name.into(),
        url: url.into(),
    }
}

fn tracking(upstream: &str) -> GitHead {
    GitHead {
        upstream: Some(upstream.into()),
        ..GitHead::default()
    }
}

#[test]
fn takes_the_remote_the_branch_tracks_not_the_first_by_name() {
    let origin = remote("origin", "https://github.com/srl-labs/containerlab");
    let fork = remote("Kentrow", "https://github.com/kentrow/containerlab");
    let nested = remote("team/fork", "https://example.com/team.git");
    let both = [fork.clone(), origin.clone()];
    assert_eq!(
        preferred_remote(&tracking("origin/main"), &both),
        Some(&origin)
    );
    assert_eq!(
        preferred_remote(&tracking("Kentrow/fix/deploy"), &both),
        Some(&fork)
    );
    assert_eq!(
        preferred_remote(&tracking("team/fork/main"), &[origin, nested.clone()]),
        Some(&nested)
    );
}

#[test]
fn falls_back_to_origin_then_to_the_first() {
    let origin = remote("origin", "https://github.com/srl-labs/containerlab");
    let fork = remote("Kentrow", "https://github.com/kentrow/containerlab");
    let head = GitHead::default();
    assert_eq!(
        preferred_remote(&head, &[fork.clone(), origin.clone()]),
        Some(&origin)
    );
    assert_eq!(
        preferred_remote(&head, std::slice::from_ref(&fork)),
        Some(&fork)
    );
    assert_eq!(preferred_remote(&head, &[]), None);
}

// --- comparisons as editor tabs ------------------------------------------------------------

fn comparison() -> DiffTab {
    DiffTab {
        target: SourceControlTarget::ssh("conn1"),
        root: "/srv/app".into(),
        request: DiffRequest {
            title: "app.ts (working tree)".into(),
            original: Some(DiffSide {
                path: "src/app.ts".into(),
                version: GitFileVersion::index(),
                label: "src/app.ts · Index".into(),
            }),
            modified: Some(DiffSide {
                path: "src/app.ts".into(),
                version: GitFileVersion::Worktree,
                label: "src/app.ts".into(),
            }),
        },
    }
}

#[test]
fn names_the_same_comparison_the_same_way_and_reads_it_back() {
    let diff = comparison();
    let path = diff_tab_path(&diff);
    assert_eq!(path, diff_tab_path(&diff.clone()));
    assert!(is_diff_tab_path(&path));
    assert_eq!(parse_diff_tab_path(&path), Some(diff.clone()));
    assert_eq!(diff_tab_file(&diff), "src/app.ts");
}

#[test]
fn never_takes_a_file_for_a_comparison() {
    assert!(!is_diff_tab_path("/srv/app/git-diff:x"));
    assert_eq!(parse_diff_tab_path("/srv/app/src/app.ts"), None);
    assert_eq!(parse_diff_tab_path("C:\\Users\\me\\app.ts"), None);
    assert_eq!(parse_diff_tab_path("git-diff:{broken"), None);
}

// --- source control actions ----------------------------------------------------------------

struct Samples {
    modified: GitFileChange,
    staged: GitFileChange,
    renamed: GitFileChange,
    fresh: GitFileChange,
    folder: GitFileChange,
    conflict: GitFileChange,
    submodule: GitFileChange,
}

fn samples() -> Samples {
    Samples {
        modified: at("src/a.ts", GitChangeArea::Unstaged, GitChangeKind::Modified),
        staged: at("src/a.ts", GitChangeArea::Staged, GitChangeKind::Modified),
        renamed: GitFileChange {
            orig_path: Some("a.ts".into()),
            ..at("b.ts", GitChangeArea::Staged, GitChangeKind::Renamed)
        },
        fresh: at(
            "new.txt",
            GitChangeArea::Untracked,
            GitChangeKind::Untracked,
        ),
        folder: at("build/", GitChangeArea::Untracked, GitChangeKind::Untracked),
        conflict: at("c.ts", GitChangeArea::Conflict, GitChangeKind::Conflict),
        submodule: GitFileChange {
            submodule: true,
            ..at(
                "vendor/lib",
                GitChangeArea::Unstaged,
                GitChangeKind::Modified,
            )
        },
    }
}

#[test]
fn offers_each_change_what_can_be_done_to_it() {
    let s = samples();
    let four = [&s.modified, &s.staged, &s.fresh, &s.conflict];
    assert_eq!(four.map(can_stage), [true, false, true, true]);
    assert_eq!(four.map(can_unstage), [false, true, false, false]);
    assert_eq!(
        [&s.modified, &s.staged, &s.fresh, &s.conflict, &s.submodule].map(can_discard),
        [true, false, true, false, false]
    );
}

#[test]
fn names_a_rename_by_both_its_paths() {
    let s = samples();
    assert_eq!(
        change_paths([&s.renamed, &s.staged]),
        ["b.ts", "a.ts", "src/a.ts"]
    );
}

#[test]
fn splits_a_discard_into_files_restored_and_files_deleted() {
    let s = samples();
    assert_eq!(
        discard_action(&[s.modified, s.fresh, s.folder]),
        SourceControlAction::Discard {
            tracked: GitPaths::list(["src/a.ts"]),
            untracked: GitPaths::list(["new.txt", "build/"]),
        }
    );
}

#[test]
fn says_what_a_discard_will_do_before_it_is_done() {
    let s = samples();
    let fresh = discard_question(std::slice::from_ref(&s.fresh));
    assert_eq!(fresh.title, "Delete “new.txt”?");
    assert_eq!(fresh.confirm_label, "Delete file");
    assert_eq!(
        discard_question(std::slice::from_ref(&s.folder)).title,
        "Delete the folder “build/”?"
    );
    assert_eq!(
        discard_question(std::slice::from_ref(&s.modified)).title,
        "Discard the changes to “a.ts”?"
    );
    let all = discard_question(&[s.modified, s.fresh, s.folder]);
    assert_eq!(all.title, "Discard 3 changes?");
    assert!(
        all.description
            .contains("2 files git does not track are deleted")
    );
}

#[test]
fn commits_what_is_staged_or_every_change_when_nothing_is() {
    let s = samples();
    let plan = commit_plan(&[s.staged.clone(), s.fresh.clone()], None, "msg");
    assert_eq!(
        (plan.all, plan.label, plan.disabled),
        (false, "Commit", false)
    );
    let plan = commit_plan(&[s.modified.clone(), s.fresh.clone()], None, "msg");
    assert_eq!((plan.all, plan.label), (true, "Commit all"));
    let plan = commit_plan(std::slice::from_ref(&s.staged), None, "  ");
    assert_eq!((plan.disabled, plan.needs_message), (false, true));
    let merge = Some(GitOperation::Merge);
    assert!(commit_plan(&[s.staged.clone(), s.conflict.clone()], merge, "msg").disabled);
    // A merge brings its own message.
    let plan = commit_plan(std::slice::from_ref(&s.staged), merge, "");
    assert_eq!(
        (plan.disabled, plan.needs_message, plan.all),
        (false, false, false)
    );
}

#[test]
fn publishes_a_branch_without_upstream_and_syncs_one_that_has_one() {
    let branch = |name: &str| GitHead {
        branch: Some(name.into()),
        ..GitHead::default()
    };
    let plan = sync_plan(&branch("feat"), Some("origin")).unwrap();
    assert_eq!(plan.label, "Publish branch");
    assert_eq!(
        plan.action,
        SourceControlAction::Push {
            remote: Some("origin".into())
        }
    );
    assert_eq!(sync_plan(&branch("feat"), None), None);
    let tracked = |ahead: u32, behind: u32| GitHead {
        branch: Some("main".into()),
        upstream: Some("origin/main".into()),
        ahead: Some(ahead),
        behind: Some(behind),
        ..GitHead::default()
    };
    let plan = sync_plan(&tracked(2, 0), Some("origin")).unwrap();
    assert_eq!(plan.label, "Push ↑2");
    assert_eq!(plan.action, SourceControlAction::Push { remote: None });
    assert_eq!(
        sync_plan(&tracked(0, 1), Some("origin")).unwrap().action,
        SourceControlAction::Pull
    );
    let plan = sync_plan(&tracked(1, 1), Some("origin")).unwrap();
    assert_eq!(plan.label, "Sync ↓1 ↑1");
    assert_eq!(plan.action, SourceControlAction::Sync);
    assert_eq!(sync_plan(&tracked(0, 0), Some("origin")), None);
    let detached = GitHead {
        oid: Some("abc".into()),
        ..GitHead::default()
    };
    assert_eq!(sync_plan(&detached, Some("origin")), None);
}

#[test]
fn finds_the_line_of_git_output_that_says_what_went_wrong() {
    assert_eq!(
        git_output_summary(
            "To github.com:me/repo.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs\nhint: Updates were rejected"
        ),
        "failed to push some refs"
    );
    assert_eq!(
        git_output_summary("hint: something\nnothing to commit, working tree clean"),
        "nothing to commit, working tree clean"
    );
    assert_eq!(git_output_summary(""), "");
}

// --- what the TypeScript answers -----------------------------------------------------------

fn golden() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/source-control/golden.json"
    )))
    .expect("golden.json")
}

fn read<T: serde::de::DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}: {value}"))
}

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Success => "success",
        Status::Error => "error",
        Status::Warning => "warning",
        Status::Info => "info",
    }
}

fn scope_json(scope: &SourceControlScope) -> Value {
    let mut out = json!({
        "key": scope.key,
        "target": scope.target,
        "label": scope.label,
        "local": scope.local,
        "tabId": scope.tab_id,
        "folders": scope.folders,
    });
    if let Some(cwd) = &scope.cwd {
        out["cwd"] = json!(cwd);
    }
    if let Some(browsed) = &scope.browsed {
        out["browsed"] = json!(browsed);
    }
    if let Some(host) = &scope.host {
        assert_eq!((host.choice, &host.record), (None, &None));
        out["host"] = json!({ "key": host.key, "label": host.label });
    }
    out
}

fn fixture_tab(value: &Value) -> ScopeTab {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    ScopeTab {
        id: text("id").unwrap(),
        profile: read(&value["profile"]),
        conn_id: text("connId"),
        status: match value["status"].as_str() {
            Some("connected") => TabStatus::Connected,
            Some("connecting") => TabStatus::Connecting,
            other => panic!("status {other:?}"),
        },
        terminal_cwd: text("terminalCwd"),
        browsed: value["sftpPlace"]["path"].as_str().map(str::to_owned),
        label: text("title").unwrap(),
    }
}

#[test]
fn says_of_changes_what_the_typescript_says() {
    let golden = golden();
    let mut all = Vec::new();
    for case in golden["changes"].as_array().unwrap() {
        let change: GitFileChange = read(&case["change"]);
        let name = &case["change"];
        assert_eq!(case["letter"], change_letter(change.kind), "{name}");
        assert_eq!(case["description"], change_description(&change), "{name}");
        assert_eq!(
            case["color"],
            status_name(change_color(change.kind)),
            "{name}"
        );
        assert_eq!(case["canDiff"], can_diff(&change), "{name}");
        assert_eq!(case["canStage"], can_stage(&change), "{name}");
        assert_eq!(case["canUnstage"], can_unstage(&change), "{name}");
        assert_eq!(case["canDiscard"], can_discard(&change), "{name}");
        let working = working_diff(&change);
        assert_eq!(case["working"], json!(working), "{name}");
        assert_eq!(
            case["commit"],
            json!(commit_diff(
                &change,
                "abcdef1234567890",
                Some("1234567890abcdef")
            )),
            "{name}"
        );
        assert_eq!(
            case["root"],
            json!(commit_diff(&change, "abcdef1234567890", None)),
            "{name}"
        );
        for opened in case["tabs"].as_array().unwrap() {
            let diff = DiffTab {
                target: read(&opened["target"]),
                root: "/srv/\"app\"".into(),
                request: working.clone(),
            };
            let path = diff_tab_path(&diff);
            assert_eq!(opened["path"], path, "{name}");
            assert_eq!(parse_diff_tab_path(&path), Some(diff.clone()), "{name}");
            assert_eq!(opened["file"], diff_tab_file(&diff), "{name}");
        }
        all.push(change);
    }
    assert_eq!(golden["changePaths"], json!(change_paths(&all)));
    assert_eq!(golden["discardAll"], json!(discard_action(&all)));
    assert_eq!(golden["counts"]["files"], changed_file_count(&all));
    let totals = line_totals(&all).unwrap();
    assert_eq!(
        golden["counts"]["totals"],
        json!({ "additions": totals.additions, "deletions": totals.deletions })
    );
    let listed: Vec<GitFileChange> = read(&golden["groups"]["changes"]);
    let groups: Vec<Value> = change_groups(&listed)
        .iter()
        .map(|group| {
            let paths: Vec<&str> = group.changes.iter().map(|c| c.path.as_str()).collect();
            json!([group.id.as_str(), group.label, paths])
        })
        .collect();
    assert_eq!(golden["groups"]["groups"], json!(groups));
}

#[test]
fn asks_and_plans_what_the_typescript_does() {
    let golden = golden();
    for case in golden["discard"].as_array().unwrap() {
        let changes: Vec<GitFileChange> = read(&case["changes"]);
        assert_eq!(case["action"], json!(discard_action(&changes)));
        let question = discard_question(&changes);
        assert_eq!(
            case["question"],
            json!({
                "title": question.title,
                "description": question.description,
                "confirmLabel": question.confirm_label,
            })
        );
    }
    for case in golden["commitPlans"].as_array().unwrap() {
        let changes: Vec<GitFileChange> = read(&case["changes"]);
        let operation: Option<GitOperation> = read(&case["operation"]);
        let plan = commit_plan(&changes, operation, case["message"].as_str().unwrap());
        assert_eq!(
            case["plan"],
            json!({
                "all": plan.all,
                "label": plan.label,
                "disabled": plan.disabled,
                "needsMessage": plan.needs_message,
                "hint": plan.hint,
            }),
            "{case}"
        );
    }
    for case in golden["syncPlans"].as_array().unwrap() {
        let head: GitHead = read(&case["head"]);
        let plan = sync_plan(&head, case["remote"].as_str());
        let plan = plan.map_or(
            Value::Null,
            |plan| json!({ "action": plan.action, "label": plan.label, "hint": plan.hint }),
        );
        assert_eq!(case["plan"], plan, "{case}");
    }
    for case in golden["actions"].as_array().unwrap() {
        let action: SourceControlAction = read(&case["action"]);
        assert_eq!(case["progress"], json!(action_progress(&action)), "{case}");
        assert_eq!(case["failure"], action_failure(&action), "{case}");
        assert_eq!(
            case["success"],
            json!([
                action_success(&action, None),
                action_success(&action, Some("main"))
            ]),
            "{case}"
        );
    }
    for case in golden["operations"].as_array().unwrap() {
        let operation: GitOperation = read(&case["operation"]);
        assert_eq!(case["label"], operation_label(operation));
        let actions = operation_actions(operation);
        let mut expected = json!({ "abort": actions.abort });
        if let Some(label) = actions.continue_label {
            expected["continue"] = json!(label);
        }
        assert_eq!(case["actions"], expected);
    }
}

#[test]
fn reads_text_and_time_as_the_typescript_does() {
    let golden = golden();
    let now = golden["now"].as_i64().unwrap();
    for case in golden["commitAge"].as_array().unwrap() {
        let seconds = case[0].as_i64().unwrap();
        assert_eq!(case[1], commit_age_in("en-US", seconds, now), "{seconds}");
    }
    for case in golden["outputs"].as_array().unwrap() {
        assert_eq!(
            case[1],
            git_output_summary(case[0].as_str().unwrap()),
            "{case}"
        );
    }
    for case in golden["split"].as_array().unwrap() {
        let parts = split_change_path(case[0].as_str().unwrap());
        assert_eq!(
            case[1],
            json!({ "name": parts.name, "dir": parts.dir }),
            "{case}"
        );
    }
    for case in golden["joins"].as_array().unwrap() {
        let joined = repository_file_path(
            case[0].as_str().unwrap(),
            case[1].as_str().unwrap(),
            case[2].as_bool().unwrap(),
        );
        assert_eq!(case[3], joined, "{case}");
    }
    for case in golden["remotes"].as_array().unwrap() {
        let head: GitHead = read(&case["head"]);
        let remotes: Vec<GitRemote> = read(&case["remotes"]);
        let preferred = preferred_remote(&head, &remotes).map(|remote| remote.name.as_str());
        assert_eq!(case["preferred"], json!(preferred), "{case}");
    }
    for case in golden["scopes"].as_array().unwrap() {
        let tab = fixture_tab(&case["tab"]);
        let scope = session_scope(&tab, case["windows"].as_bool().unwrap(), no_host);
        let scope = scope.as_ref().map_or(Value::Null, scope_json);
        assert_eq!(case["scope"], scope, "{case}");
    }
}
