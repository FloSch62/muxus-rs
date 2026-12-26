//! Source control (`shared/src/source-control.ts`): the git repositories that the folders
//! open in a window's sessions belong to, read on the computer or the host each folder is on,
//! and what the view does to them: stage, discard, commit, push, stash.

use serde::de::{self, Deserializer, SeqAccess, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

fn is_false(value: &bool) -> bool {
    !*value
}

/// Where a folder is: this computer, or the far end of a live SSH connection.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SourceControlTarget {
    Local,
    Ssh {
        #[serde(rename = "connId")]
        conn_id: String,
    },
}

impl SourceControlTarget {
    pub fn ssh(conn_id: impl Into<String>) -> Self {
        SourceControlTarget::Ssh {
            conn_id: conn_id.into(),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, SourceControlTarget::Local)
    }
}

/// How a file differs, in one of the areas below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitChangeKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Untracked,
    Conflict,
}

/// Where the change sits: staged for the next commit, in the working tree only, not tracked
/// at all, or a merge conflict still to be resolved. A file changed both in the index and
/// after that is listed in both areas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitChangeArea {
    Staged,
    Unstaged,
    Untracked,
    Conflict,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitFileChange {
    /// Relative to the repository root, with `/`. A folder of untracked files ends in `/`.
    pub path: String,
    /// The path it had before a rename or copy.
    pub orig_path: Option<String>,
    pub area: GitChangeArea,
    pub kind: GitChangeKind,
    /// For a conflict: who changed it how, e.g. `both modified`.
    pub conflict: Option<String>,
    /// Lines added and removed; absent for binary files and where git did not count.
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub binary: bool,
    /// The entry is a submodule.
    #[serde(default, skip_serializing_if = "is_false")]
    pub submodule: bool,
}

impl GitFileChange {
    /// A change with nothing but where it is and what it is.
    pub fn new(path: impl Into<String>, area: GitChangeArea, kind: GitChangeKind) -> Self {
        Self {
            path: path.into(),
            orig_path: None,
            area,
            kind,
            conflict: None,
            additions: None,
            deletions: None,
            binary: false,
            submodule: false,
        }
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHead {
    /// The checked out branch; absent while detached.
    pub branch: Option<String>,
    /// The commit checked out; absent before the first commit.
    pub oid: Option<String>,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
}

/// Something under way in the repository that a commit or `--continue` finishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GitOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
}

impl GitOperation {
    /// The word git and the view's sentences use for it.
    pub fn as_str(self) -> &'static str {
        match self {
            GitOperation::Merge => "merge",
            GitOperation::Rebase => "rebase",
            GitOperation::CherryPick => "cherry-pick",
            GitOperation::Revert => "revert",
            GitOperation::Bisect => "bisect",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitCommitSummary {
    pub hash: String,
    pub short_hash: String,
    /// Committer time, in seconds since the epoch.
    pub time: i64,
    pub author: String,
    /// Branches and tags pointing at it, as `git log --decorate` names them.
    pub refs: Vec<String>,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStash {
    /// `stash@{0}`.
    #[serde(rename = "ref")]
    pub reference: String,
    pub hash: String,
    pub time: i64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRemote {
    pub name: String,
    /// The fetch URL, without any user name or password written into it.
    pub url: String,
}

#[skip_serializing_none]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepository {
    /// The top of the working tree, as git prints it on that system.
    pub root: String,
    /// The open folders inside it.
    pub folders: Vec<String>,
    pub head: GitHead,
    pub operation: Option<GitOperation>,
    pub changes: Vec<GitFileChange>,
    /// More files changed than are listed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    pub stashes: Vec<GitStash>,
    pub commits: Vec<GitCommitSummary>,
    pub remotes: Vec<GitRemote>,
}

/// A folder that is in no repository git can read, with git's reason when it is not just that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitFolderProblem {
    pub folder: String,
    pub message: String,
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum SourceControlStatusResponse {
    #[serde(rename_all = "camelCase")]
    Ok {
        git_version: Option<String>,
        repositories: Vec<GitRepository>,
        /// Folders git refused, e.g. a repository owned by another user.
        problems: Vec<GitFolderProblem>,
    },
    /// The computer or host has no `git` to run.
    NoGit,
    /// The host runs no shell commands for Muxus: a network device, a forced command.
    Unsupported { message: String },
}

impl SourceControlStatusResponse {
    /// A reading that found nothing: no repository and no problem.
    pub fn empty() -> Self {
        SourceControlStatusResponse::Ok {
            git_version: None,
            repositories: Vec::new(),
            problems: Vec::new(),
        }
    }

    /// The repositories of a reading that worked.
    pub fn repositories(&self) -> &[GitRepository] {
        match self {
            SourceControlStatusResponse::Ok { repositories, .. } => repositories,
            _ => &[],
        }
    }
}

/// One version of a file: in a commit or the index (`rev` is `HEAD`, a commit, a commit's
/// first parent as `<hash>^1`, or `""` for the index), or as it is in the working tree.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GitFileVersion {
    Rev { rev: String },
    Worktree,
}

impl GitFileVersion {
    pub fn rev(rev: impl Into<String>) -> Self {
        GitFileVersion::Rev { rev: rev.into() }
    }

    /// The last commit.
    pub fn head() -> Self {
        Self::rev("HEAD")
    }

    /// What is staged.
    pub fn index() -> Self {
        Self::rev("")
    }

    /// A working tree file and the index change under a view; commits never do.
    pub fn changes_under_the_view(&self) -> bool {
        match self {
            GitFileVersion::Worktree => true,
            GitFileVersion::Rev { rev } => rev.is_empty(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum SourceControlFileResponse {
    Ok {
        text: String,
    },
    /// The file is not in that version: added since, or deleted.
    Missing,
    Binary,
    TooLarge {
        bytes: u64,
    },
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceControlCommitResponse {
    pub hash: String,
    /// The whole message.
    pub message: String,
    pub author: String,
    pub time: i64,
    /// The commit's first parent, which the files are compared with; absent for a root commit.
    pub parent: Option<String>,
    pub files: Vec<GitFileChange>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// A stash as an action names it: its place in the list, and the commit that must still be there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitStashRef {
    #[serde(rename = "ref")]
    pub reference: String,
    pub hash: String,
}

/// The paths an action names: those the status listed, or `'all'`, every change git sees,
/// listed or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitPaths {
    All,
    List(Vec<String>),
}

impl GitPaths {
    pub fn list<I, S>(paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        GitPaths::List(paths.into_iter().map(Into::into).collect())
    }

    /// No path at all: the action then does nothing.
    pub fn is_empty(&self) -> bool {
        matches!(self, GitPaths::List(paths) if paths.is_empty())
    }
}

impl Serialize for GitPaths {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            GitPaths::All => serializer.serialize_str("all"),
            GitPaths::List(paths) => paths.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for GitPaths {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PathsVisitor;

        impl<'de> Visitor<'de> for PathsVisitor {
            type Value = GitPaths;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("\"all\" or a list of paths")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<GitPaths, E> {
                if value == "all" {
                    Ok(GitPaths::All)
                } else {
                    Err(E::invalid_value(de::Unexpected::Str(value), &self))
                }
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<GitPaths, A::Error> {
                let mut paths = Vec::new();
                while let Some(path) = seq.next_element::<String>()? {
                    paths.push(path);
                }
                Ok(GitPaths::List(paths))
            }
        }

        deserializer.deserialize_any(PathsVisitor)
    }
}

/// Something the view does to a repository. Paths are relative to its root, as the status
/// lists them.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SourceControlAction {
    /// Into the index: changes, new files, deletions, and conflicts marked resolved.
    Stage {
        paths: GitPaths,
    },
    Unstage {
        paths: GitPaths,
    },
    /// Back to what is staged, else the last commit, for `tracked`; `untracked` files and
    /// folders are deleted. Either may be empty.
    Discard {
        tracked: GitPaths,
        untracked: GitPaths,
    },
    Commit {
        /// Empty keeps the message there is: the commit amended, or a merge's.
        message: String,
        /// Stage every change first, untracked files included.
        #[serde(default, skip_serializing_if = "is_false")]
        all: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        amend: bool,
        /// Push once it is made.
        #[serde(default, skip_serializing_if = "is_false")]
        push: bool,
        /// Where a branch without an upstream is published by that push.
        remote: Option<String>,
    },
    /// The last commit taken back, its changes left staged.
    UndoCommit,
    Fetch,
    Pull,
    /// A branch without an upstream is published to `remote` and tracks it from then on.
    Push {
        remote: Option<String>,
    },
    /// Pull, then push.
    Sync,
    Stash {
        #[serde(default, skip_serializing_if = "is_false")]
        untracked: bool,
        message: Option<String>,
    },
    StashApply {
        stash: GitStashRef,
    },
    StashPop {
        stash: GitStashRef,
    },
    StashDrop {
        stash: GitStashRef,
    },
    /// Finish what is under way: a commit for a merge, `--continue` for the rest.
    Continue {
        operation: GitOperation,
    },
    Abort {
        operation: GitOperation,
    },
}

/// `SourceControlAction['kind']`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceControlActionKind {
    Stage,
    Unstage,
    Discard,
    Commit,
    UndoCommit,
    Fetch,
    Pull,
    Push,
    Sync,
    Stash,
    StashApply,
    StashPop,
    StashDrop,
    Continue,
    Abort,
}

impl SourceControlAction {
    pub fn kind(&self) -> SourceControlActionKind {
        use SourceControlActionKind as Kind;
        match self {
            SourceControlAction::Stage { .. } => Kind::Stage,
            SourceControlAction::Unstage { .. } => Kind::Unstage,
            SourceControlAction::Discard { .. } => Kind::Discard,
            SourceControlAction::Commit { .. } => Kind::Commit,
            SourceControlAction::UndoCommit => Kind::UndoCommit,
            SourceControlAction::Fetch => Kind::Fetch,
            SourceControlAction::Pull => Kind::Pull,
            SourceControlAction::Push { .. } => Kind::Push,
            SourceControlAction::Sync => Kind::Sync,
            SourceControlAction::Stash { .. } => Kind::Stash,
            SourceControlAction::StashApply { .. } => Kind::StashApply,
            SourceControlAction::StashPop { .. } => Kind::StashPop,
            SourceControlAction::StashDrop { .. } => Kind::StashDrop,
            SourceControlAction::Continue { .. } => Kind::Continue,
            SourceControlAction::Abort { .. } => Kind::Abort,
        }
    }

    /// A commit of `message` with nothing else asked for.
    pub fn commit(message: impl Into<String>) -> Self {
        SourceControlAction::Commit {
            message: message.into(),
            all: false,
            amend: false,
            push: false,
            remote: None,
        }
    }
}

#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceControlActionResponse {
    pub ok: bool,
    /// What git said, its last lines; for a failure, why.
    pub output: String,
    /// The folders as they are now; absent when the action did not finish.
    pub status: Option<SourceControlStatusResponse>,
}

/// The longest commit message taken.
pub const MAX_COMMIT_MESSAGE_LENGTH: usize = 64 * 1024;

/// Files above this size are not compared, as the editor refuses larger ones.
pub const MAX_SOURCE_CONTROL_FILE_BYTES: u64 = 8 * 1024 * 1024;

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A commit's hash as git prints it: 7 to 64 lower-case hex digits.
pub fn is_git_hash(value: &str) -> bool {
    (7..=64).contains(&value.len()) && is_lower_hex(value)
}

/// A remote's name as git allows it, and nothing a shell or git could take for an option.
pub fn is_git_remote_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    let Some((first, rest)) = bytes.split_first() else {
        return false;
    };
    (first.is_ascii_alphanumeric() || *first == b'_')
        && rest.len() <= 199
        && rest
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
        && !name.contains("..")
}

/// `stash@{n}`, the only stash names an action takes.
pub fn is_git_stash_ref(reference: &str) -> bool {
    reference
        .strip_prefix("stash@{")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|digits| {
            (1..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
        })
}

/// A revision a file version may name; anything else is refused before it reaches a shell.
pub fn is_git_file_rev(rev: &str) -> bool {
    rev.is_empty() || rev == "HEAD" || is_git_hash(rev.strip_suffix("^1").unwrap_or(rev))
}

/// The last part of a repository root, whichever separator the system uses.
pub fn repository_name(root: &str) -> &str {
    root.split(['\\', '/'])
        .rfind(|part| !part.is_empty())
        .unwrap_or(root)
}

#[cfg(test)]
mod tests {
    //! The parts of `tests/unit/server/source-control.test.ts` that test what lives here, and
    //! the JSON both builds write.

    use super::*;
    use serde_json::json;

    #[test]
    fn only_lets_plain_revisions_through_to_the_shell() {
        assert!(is_git_file_rev(""));
        assert!(is_git_file_rev("HEAD"));
        assert!(is_git_file_rev("abc1234^1"));
        assert!(!is_git_file_rev("HEAD; rm -rf ~"));
        assert!(!is_git_file_rev("--output=x"));
        assert!(!is_git_file_rev("abc123"));
        assert!(!is_git_file_rev("ABC1234"));
        assert!(!is_git_file_rev("abc1234^2"));
        assert!(!is_git_file_rev("abc1234\n"));
    }

    #[test]
    fn names_only_remotes_and_stashes_git_would_take() {
        assert!(is_git_remote_name("origin"));
        assert!(is_git_remote_name("fork/one"));
        assert!(!is_git_remote_name("--upload-pack=x"));
        assert!(!is_git_remote_name("a b"));
        assert!(!is_git_remote_name(""));
        assert!(!is_git_remote_name("a..b"));
        assert!(is_git_remote_name(&format!("a{}", "b".repeat(199))));
        assert!(!is_git_remote_name(&format!("a{}", "b".repeat(200))));
        assert!(is_git_stash_ref("stash@{3}"));
        assert!(!is_git_stash_ref("stash@{3}; id"));
        assert!(!is_git_stash_ref("stash@{}"));
        assert!(!is_git_stash_ref("stash@{1234567}"));
    }

    #[test]
    fn names_a_repository_by_the_last_part_of_its_root() {
        assert_eq!(repository_name("/srv/app"), "app");
        assert_eq!(repository_name("/srv/app/"), "app");
        assert_eq!(repository_name(r"C:\Users\me\repo"), "repo");
        assert_eq!(repository_name("//wsl.localhost/Ubuntu/home/me"), "me");
        assert_eq!(repository_name("/"), "/");
        assert_eq!(repository_name(""), "");
    }

    #[test]
    fn writes_targets_and_versions_as_the_typescript_does() {
        assert_eq!(
            serde_json::to_string(&SourceControlTarget::Local).unwrap(),
            r#"{"kind":"local"}"#
        );
        assert_eq!(
            serde_json::to_string(&SourceControlTarget::ssh("conn1")).unwrap(),
            r#"{"kind":"ssh","connId":"conn1"}"#
        );
        assert_eq!(
            serde_json::to_string(&GitFileVersion::index()).unwrap(),
            r#"{"kind":"rev","rev":""}"#
        );
        assert_eq!(
            serde_json::to_string(&GitFileVersion::Worktree).unwrap(),
            r#"{"kind":"worktree"}"#
        );
    }

    #[test]
    fn leaves_out_what_a_change_does_not_have() {
        let mut change = GitFileChange::new("b.txt", GitChangeArea::Staged, GitChangeKind::Renamed);
        change.orig_path = Some("a.txt".into());
        assert_eq!(
            serde_json::to_value(&change).unwrap(),
            json!({ "path": "b.txt", "origPath": "a.txt", "area": "staged", "kind": "renamed" })
        );
        let read: GitFileChange = serde_json::from_value(json!({
            "path": "vendor/lib", "area": "unstaged", "kind": "type-changed", "submodule": true,
        }))
        .unwrap();
        assert!(read.submodule && !read.binary);
        assert_eq!(read.kind, GitChangeKind::TypeChanged);
    }

    #[test]
    fn reads_and_writes_every_status() {
        let ok: SourceControlStatusResponse = serde_json::from_value(json!({
            "status": "ok",
            "gitVersion": "2.43.0",
            "repositories": [{
                "root": "/srv/app",
                "folders": ["/srv/app"],
                "head": { "branch": "main", "upstream": "origin/main", "ahead": 1, "behind": 0 },
                "operation": "cherry-pick",
                "changes": [],
                "stashes": [{ "ref": "stash@{0}", "hash": "abcdef1", "time": 5, "message": "wip" }],
                "commits": [{
                    "hash": "abcdef1", "shortHash": "abcdef1", "time": 7, "author": "Me",
                    "refs": ["HEAD -> main"], "subject": "first",
                }],
                "remotes": [{ "name": "origin", "url": "https://example.com/a.git" }],
            }],
            "problems": [{ "folder": "/x", "message": "refused" }],
        }))
        .unwrap();
        let repository = &ok.repositories()[0];
        assert_eq!(repository.operation, Some(GitOperation::CherryPick));
        assert_eq!(repository.stashes[0].reference, "stash@{0}");
        assert_eq!(repository.commits[0].short_hash, "abcdef1");
        assert!(!repository.truncated);
        assert_eq!(
            serde_json::to_value(SourceControlStatusResponse::NoGit).unwrap(),
            json!({ "status": "no-git" })
        );
        assert_eq!(
            serde_json::to_value(SourceControlStatusResponse::empty()).unwrap(),
            json!({ "status": "ok", "repositories": [], "problems": [] })
        );
        assert_eq!(
            serde_json::to_value(SourceControlFileResponse::TooLarge { bytes: 9 }).unwrap(),
            json!({ "status": "too-large", "bytes": 9 })
        );
    }

    #[test]
    fn reads_and_writes_every_action() {
        let cases = [
            (
                SourceControlAction::Stage {
                    paths: GitPaths::All,
                },
                json!({ "kind": "stage", "paths": "all" }),
            ),
            (
                SourceControlAction::Discard {
                    tracked: GitPaths::list(["a.txt"]),
                    untracked: GitPaths::list(Vec::<String>::new()),
                },
                json!({ "kind": "discard", "tracked": ["a.txt"], "untracked": [] }),
            ),
            (
                SourceControlAction::commit("msg"),
                json!({ "kind": "commit", "message": "msg" }),
            ),
            (
                SourceControlAction::Commit {
                    message: String::new(),
                    all: true,
                    amend: true,
                    push: true,
                    remote: Some("origin".into()),
                },
                json!({
                    "kind": "commit", "message": "", "all": true, "amend": true, "push": true,
                    "remote": "origin",
                }),
            ),
            (
                SourceControlAction::UndoCommit,
                json!({ "kind": "undo-commit" }),
            ),
            (
                SourceControlAction::Push { remote: None },
                json!({ "kind": "push" }),
            ),
            (
                SourceControlAction::Stash {
                    untracked: true,
                    message: None,
                },
                json!({ "kind": "stash", "untracked": true }),
            ),
            (
                SourceControlAction::StashDrop {
                    stash: GitStashRef {
                        reference: "stash@{1}".into(),
                        hash: "abcdef1".into(),
                    },
                },
                json!({ "kind": "stash-drop", "stash": { "ref": "stash@{1}", "hash": "abcdef1" } }),
            ),
            (
                SourceControlAction::Abort {
                    operation: GitOperation::Rebase,
                },
                json!({ "kind": "abort", "operation": "rebase" }),
            ),
        ];
        for (action, wire) in cases {
            assert_eq!(serde_json::to_value(&action).unwrap(), wire);
            assert_eq!(
                serde_json::from_value::<SourceControlAction>(wire).unwrap(),
                action
            );
        }
        assert!(
            serde_json::from_value::<SourceControlAction>(
                json!({ "kind": "stage", "paths": "some" })
            )
            .is_err()
        );
    }
}
