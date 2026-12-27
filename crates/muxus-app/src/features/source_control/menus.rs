//! What the rows of the view offer, in words and in what a click does: the menus, the buttons
//! a row shows under the pointer and the questions asked before something is lost
//! (`SourceControlPanel.tsx`, `SourceControlRepository.tsx`, `SourceControlRows.tsx` and
//! `SourceControlCommitBox.tsx` in `client/src/components`). Nothing here draws: the panel
//! runs a [`Command`] against the repository as it is when the click lands.

use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitCommitSummary, GitFileChange, GitOperation, GitPaths,
    GitRepository, GitStash, GitStashRef, SourceControlAction,
};

use super::activity::ActionFailure;
use super::model::{
    ChangeGroup, ChangeGroupId, CommitPlan, DiffRequest, DiscardQuestion, SourceControlScope,
    can_discard, can_stage, can_unstage, change_paths, commit_age, discard_action,
    discard_question, git_output_summary, operation_actions, operation_label, preferred_remote,
    repository_file_path,
};

/// `CommitOptions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitOptions {
    pub all: bool,
    pub amend: bool,
    pub push: bool,
}

/// What a click on the view asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Run a git action on a repository.
    Act {
        root: String,
        action: SourceControlAction,
    },
    /// Discard these changes, once the person agreed.
    Discard {
        root: String,
        changes: Vec<GitFileChange>,
    },
    /// Commit with the message written in the box.
    Commit {
        root: String,
        options: CommitOptions,
    },
    /// Ask for a message, then stash.
    Stash {
        root: String,
        untracked: bool,
    },
    /// Drop a stash, once the person agreed.
    DropStash {
        root: String,
        stash: GitStash,
    },
    /// Abort what is under way, once the person agreed.
    Abort {
        root: String,
        operation: GitOperation,
    },
    OpenDiff {
        root: String,
        request: DiffRequest,
        keep: bool,
    },
    OpenFile {
        root: String,
        path: String,
    },
    /// To the clipboard; `what` finishes "Copied the …".
    Copy {
        text: String,
        what: String,
    },
    /// A commit's whole message once it was read, its first line until then.
    CopyMessage {
        root: String,
        hash: String,
        title: String,
    },
    TurnOffHost,
    TurnOnHost,
    /// Read git again.
    Refresh,
    /// Take a failure's notice away.
    Dismiss {
        key: String,
    },
    /// Fold or unfold a row.
    Fold {
        key: String,
    },
    /// Fold or unfold a commit or a stash; opening it reads what it changed.
    FoldEntry {
        key: String,
        root: String,
        hash: String,
    },
}

/// `PanelMenuItem`.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    pub label: String,
    pub icon: Option<&'static str>,
    pub command: Command,
    pub disabled: bool,
    /// A line above the entry, unless it is the first.
    pub divider: bool,
    pub danger: bool,
}

impl MenuEntry {
    pub fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            icon: None,
            command,
            disabled: false,
            divider: false,
            danger: false,
        }
    }

    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn divider(mut self, divider: bool) -> Self {
        self.divider = divider;
        self
    }

    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

/// `RowAction`: a small button a row shows while the pointer is over it.
#[derive(Clone, Debug, PartialEq)]
pub struct RowAction {
    pub label: &'static str,
    pub icon: &'static str,
    pub command: Command,
}

/// A button of a notice.
#[derive(Clone, Debug, PartialEq)]
pub struct NoticeAction {
    pub label: String,
    pub command: Command,
}

impl NoticeAction {
    pub fn new(label: impl Into<String>, command: Command) -> Self {
        Self {
            label: label.into(),
            command,
        }
    }
}

fn act(repo: &GitRepository, action: SourceControlAction) -> Command {
    Command::Act {
        root: repo.root.clone(),
        action,
    }
}

/// `branchSummary`: the branch, or the commit while detached, and how far it is from its
/// upstream.
pub fn branch_summary(repo: &GitRepository) -> String {
    let head = &repo.head;
    let name = match (&head.branch, &head.oid) {
        (Some(branch), _) => branch.clone(),
        (None, Some(oid)) => format!("{} (detached)", oid.chars().take(7).collect::<String>()),
        (None, None) => "no commits yet".to_owned(),
    };
    let mut parts = vec![name];
    let sync: Vec<String> = [
        head.ahead.filter(|n| *n > 0).map(|n| format!("↑{n}")),
        head.behind.filter(|n| *n > 0).map(|n| format!("↓{n}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !sync.is_empty() {
        parts.push(sync.join(" "));
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" ")
}

/// `repositoryTooltip`, line by line.
pub fn repository_tooltip(repo: &GitRepository) -> Vec<String> {
    let mut lines = vec![
        repo.root.clone(),
        match &repo.head.upstream {
            Some(upstream) => format!("Tracking {upstream}"),
            None => "No upstream branch".to_owned(),
        },
    ];
    if let Some(remote) = preferred_remote(&repo.head, &repo.remotes) {
        lines.push(format!("{}: {}", remote.name, remote.url));
    }
    lines
}

/// The name of the remote a new branch is published to.
pub fn remote_name(repo: &GitRepository) -> Option<&str> {
    preferred_remote(&repo.head, &repo.remotes).map(|remote| remote.name.as_str())
}

/// `pathsFor`: what was seen is what goes, unless the list was cut off and there is no other
/// way to name them all.
pub fn paths_for(repo: &GitRepository, changes: &[GitFileChange]) -> GitPaths {
    if repo.truncated && changes.len() > 1 {
        GitPaths::All
    } else {
        GitPaths::List(change_paths(changes))
    }
}

fn stage(repo: &GitRepository, changes: &[GitFileChange]) -> Command {
    act(
        repo,
        SourceControlAction::Stage {
            paths: paths_for(repo, changes),
        },
    )
}

fn unstage(repo: &GitRepository, changes: &[GitFileChange]) -> Command {
    act(
        repo,
        SourceControlAction::Unstage {
            paths: paths_for(repo, changes),
        },
    )
}

fn discard(repo: &GitRepository, changes: &[GitFileChange]) -> Command {
    Command::Discard {
        root: repo.root.clone(),
        changes: changes.to_vec(),
    }
}

fn copy(text: impl Into<String>, what: impl Into<String>) -> Command {
    Command::Copy {
        text: text.into(),
        what: what.into(),
    }
}

/// The session's menu: its folders to copy, and the host to turn off.
pub fn session_menu(scope: &SourceControlScope, enabled: bool) -> Vec<MenuEntry> {
    let mut items: Vec<MenuEntry> = scope
        .folders
        .iter()
        .map(|folder| {
            MenuEntry::new(
                if scope.cwd.as_deref() == Some(folder.as_str()) {
                    "Copy terminal folder"
                } else {
                    "Copy file browser folder"
                },
                copy(folder.clone(), "folder path"),
            )
            .icon("ContentCopyOutlined")
        })
        .collect();
    if !scope.local && enabled {
        items.push(
            MenuEntry::new("Turn off for this host", Command::TurnOffHost)
                .icon("VisibilityOffOutlined"),
        );
    }
    items
}

/// What the view says of a session git is not read for.
pub fn off_notice(scope: &SourceControlScope, remote: bool) -> String {
    let own_choice = scope.host.as_ref().and_then(|host| host.choice) == Some(false);
    if remote || own_choice {
        let label = scope
            .host
            .as_ref()
            .map_or(scope.label.as_str(), |host| host.label.as_str());
        format!("Source control is off for {label}.")
    } else {
        "Source control is off for SSH hosts.".to_owned()
    }
}

pub const NO_SESSION: &str = "Open a local or SSH session in a git repository, or browse to one in the file browser, to see its changes here.";
pub const NO_FOLDER: &str = "This session's folder is not known yet. It shows once the shell reports it, or once you browse to a folder in the file browser.";

/// What the view says where git found no repository.
pub fn no_repository(folders: usize) -> &'static str {
    if folders > 1 {
        "Neither folder is in a git repository."
    } else {
        "This folder is not in a git repository."
    }
}

pub fn no_git(local: bool) -> &'static str {
    if local {
        "git is not installed on this computer."
    } else {
        "git is not installed on this host."
    }
}

/// `repoMenu`.
pub fn repository_menu(repo: &GitRepository, busy: bool) -> Vec<MenuEntry> {
    let remote = remote_name(repo);
    let upstream = repo.head.upstream.is_some();
    let untracked = repo
        .changes
        .iter()
        .any(|change| change.area == GitChangeArea::Untracked);
    let mut items = Vec::new();
    if upstream {
        items.push(
            MenuEntry::new("Pull", act(repo, SourceControlAction::Pull))
                .icon("CloudDownloadOutlined")
                .disabled(busy),
        );
    }
    if repo.head.branch.is_some() && (upstream || remote.is_some()) {
        items.push(
            MenuEntry::new(
                if upstream {
                    "Push".to_owned()
                } else {
                    format!("Publish branch to {}", remote.unwrap_or_default())
                },
                act(
                    repo,
                    SourceControlAction::Push {
                        remote: if upstream {
                            None
                        } else {
                            remote.map(str::to_owned)
                        },
                    },
                ),
            )
            .icon("CloudUploadOutlined")
            .disabled(busy),
        );
    }
    if !repo.remotes.is_empty() {
        items.push(MenuEntry::new("Fetch", act(repo, SourceControlAction::Fetch)).disabled(busy));
    }
    if !repo.changes.is_empty() {
        items.push(
            MenuEntry::new(
                "Stash changes…",
                Command::Stash {
                    root: repo.root.clone(),
                    untracked: false,
                },
            )
            .icon("ArchiveOutlined")
            .divider(true),
        );
        if untracked {
            items.push(MenuEntry::new(
                "Stash all, untracked files too…",
                Command::Stash {
                    root: repo.root.clone(),
                    untracked: true,
                },
            ));
        }
    }
    if let Some(stash) = repo.stashes.first() {
        items.push(
            MenuEntry::new(
                "Pop latest stash",
                act(
                    repo,
                    SourceControlAction::StashPop {
                        stash: stash_ref(stash),
                    },
                ),
            )
            .icon("UnarchiveOutlined")
            .divider(repo.changes.is_empty()),
        );
    }
    items.push(
        MenuEntry::new("Copy repository path", copy(repo.root.clone(), "path"))
            .icon("ContentCopyOutlined")
            .divider(true),
    );
    if let Some(branch) = &repo.head.branch {
        items.push(MenuEntry::new(
            "Copy branch name",
            copy(branch.clone(), "branch name"),
        ));
    }
    if let Some(remote) = preferred_remote(&repo.head, &repo.remotes) {
        items.push(MenuEntry::new(
            format!("Copy {} URL", remote.name),
            copy(remote.url.clone(), format!("{} URL", remote.name)),
        ));
    }
    items
}

fn stash_ref(stash: &GitStash) -> GitStashRef {
    GitStashRef {
        reference: stash.reference.clone(),
        hash: stash.hash.clone(),
    }
}

/// `groupActions`.
pub fn group_actions(repo: &GitRepository, group: &ChangeGroup) -> Vec<RowAction> {
    match group.id {
        ChangeGroupId::Conflict => vec![RowAction {
            label: "Mark all resolved (stage)",
            icon: "Add",
            command: stage(repo, &group.changes),
        }],
        ChangeGroupId::Staged => vec![RowAction {
            label: "Unstage all",
            icon: "Remove",
            command: unstage(repo, &group.changes),
        }],
        ChangeGroupId::Changes => {
            let mut actions = Vec::new();
            if group.changes.iter().any(can_discard) {
                actions.push(RowAction {
                    label: "Discard all",
                    icon: "Undo",
                    command: discard(repo, &group.changes),
                });
            }
            actions.push(RowAction {
                label: "Stage all",
                icon: "Add",
                command: stage(repo, &group.changes),
            });
            actions
        }
    }
}

/// `changeActions`: stage, unstage, discard, beside the name under the pointer.
pub fn change_actions(repo: &GitRepository, change: &GitFileChange) -> Vec<RowAction> {
    let one = std::slice::from_ref(change);
    let mut actions = Vec::new();
    if can_discard(change) {
        actions.push(RowAction {
            label: if change.area == GitChangeArea::Untracked {
                "Delete"
            } else {
                "Discard changes"
            },
            icon: "Undo",
            command: discard(repo, one),
        });
    }
    if can_stage(change) {
        actions.push(RowAction {
            label: if change.area == GitChangeArea::Conflict {
                "Mark resolved (stage)"
            } else {
                "Stage"
            },
            icon: "Add",
            command: stage(repo, one),
        });
    }
    if can_unstage(change) {
        actions.push(RowAction {
            label: "Unstage",
            icon: "Remove",
            command: unstage(repo, one),
        });
    }
    actions
}

/// `changeMenu`: the same in the context menu, after opening.
pub fn change_menu(repo: &GitRepository, change: &GitFileChange) -> Vec<MenuEntry> {
    let one = std::slice::from_ref(change);
    let mut items = Vec::new();
    if can_stage(change) {
        items.push(
            MenuEntry::new(
                if change.area == GitChangeArea::Conflict {
                    "Mark resolved (stage)"
                } else {
                    "Stage changes"
                },
                stage(repo, one),
            )
            .icon("Add"),
        );
    }
    if can_unstage(change) {
        items.push(MenuEntry::new("Unstage changes", unstage(repo, one)).icon("Remove"));
    }
    if can_discard(change) {
        items.push(
            MenuEntry::new(
                if change.area == GitChangeArea::Untracked {
                    "Delete file…"
                } else {
                    "Discard changes…"
                },
                discard(repo, one),
            )
            .icon("Undo")
            .danger(),
        );
    }
    items
}

/// The whole menu of a changed file's row: opening it, what `items` offer, copying its path.
pub fn change_row_menu(
    root: &str,
    windows: bool,
    change: &GitFileChange,
    open: Option<DiffRequest>,
    open_file: bool,
    items: Vec<MenuEntry>,
) -> Vec<MenuEntry> {
    let mut menu = Vec::new();
    if let Some(request) = open {
        menu.push(
            MenuEntry::new(
                "Open changes",
                Command::OpenDiff {
                    root: root.to_owned(),
                    request,
                    keep: false,
                },
            )
            .icon("DifferenceOutlined"),
        );
    }
    if open_file {
        menu.push(
            MenuEntry::new(
                "Open file",
                Command::OpenFile {
                    root: root.to_owned(),
                    path: change.path.clone(),
                },
            )
            .icon("InsertDriveFileOutlined"),
        );
    }
    menu.extend(items.into_iter().enumerate().map(|(index, item)| {
        if index == 0 { item.divider(true) } else { item }
    }));
    menu.push(
        MenuEntry::new(
            "Copy path",
            copy(repository_file_path(root, &change.path, windows), "path"),
        )
        .icon("ContentCopyOutlined")
        .divider(true),
    );
    menu.push(MenuEntry::new(
        "Copy relative path",
        copy(change.path.clone(), "relative path"),
    ));
    menu
}

/// `stashMenu`.
pub fn stash_menu(repo: &GitRepository, hash: &str) -> Vec<MenuEntry> {
    let Some(stash) = repo.stashes.iter().find(|stash| stash.hash == hash) else {
        return Vec::new();
    };
    vec![
        MenuEntry::new(
            "Apply stash",
            act(
                repo,
                SourceControlAction::StashApply {
                    stash: stash_ref(stash),
                },
            ),
        )
        .icon("UnarchiveOutlined"),
        MenuEntry::new(
            "Pop stash",
            act(
                repo,
                SourceControlAction::StashPop {
                    stash: stash_ref(stash),
                },
            ),
        ),
        MenuEntry::new(
            "Drop stash…",
            Command::DropStash {
                root: repo.root.clone(),
                stash: stash.clone(),
            },
        )
        .danger(),
    ]
}

/// `commitMenu`: the commit checked out can be taken back while another is under it.
pub fn commit_menu(repo: &GitRepository, hash: &str, busy: bool) -> Vec<MenuEntry> {
    if repo.head.oid.as_deref() == Some(hash) && repo.commits.len() > 1 {
        vec![
            MenuEntry::new("Undo commit", act(repo, SourceControlAction::UndoCommit))
                .icon("Undo")
                .disabled(busy),
        ]
    } else {
        Vec::new()
    }
}

/// A commit or a stash: both are commits, and both open to the files they changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    pub hash: String,
    pub title: String,
    pub meta: String,
    pub refs: Vec<String>,
    pub copy_label: &'static str,
}

pub fn commit_entry(commit: &GitCommitSummary, now_ms: i64) -> HistoryEntry {
    HistoryEntry {
        hash: commit.hash.clone(),
        title: commit.subject.clone(),
        meta: format!(
            "{} · {} · {}",
            commit.short_hash,
            commit.author,
            commit_age(commit.time, now_ms)
        ),
        refs: commit
            .refs
            .iter()
            .map(|name| name.strip_prefix("HEAD -> ").unwrap_or(name).to_owned())
            .filter(|name| name != "HEAD")
            .collect(),
        copy_label: "Copy commit hash",
    }
}

pub fn stash_entry(stash: &GitStash, now_ms: i64) -> HistoryEntry {
    HistoryEntry {
        hash: stash.hash.clone(),
        title: stash.message.clone(),
        meta: format!("{} · {}", stash.reference, commit_age(stash.time, now_ms)),
        refs: Vec::new(),
        copy_label: "Copy stash hash",
    }
}

/// The menu of a commit's or a stash's row: what `items` offer, then copying it.
pub fn history_menu(root: &str, entry: &HistoryEntry, items: Vec<MenuEntry>) -> Vec<MenuEntry> {
    let mut menu = items;
    menu.push(
        MenuEntry::new(entry.copy_label, copy(entry.hash.clone(), "hash"))
            .icon("ContentCopyOutlined")
            .divider(true),
    );
    menu.push(MenuEntry::new(
        "Copy message",
        Command::CopyMessage {
            root: root.to_owned(),
            hash: entry.hash.clone(),
            title: entry.title.clone(),
        },
    ));
    menu
}

/// The rest of a commit's message, under its first line.
pub fn message_body(message: &str) -> Option<String> {
    let body = message.split('\n').skip(1).collect::<Vec<_>>().join("\n");
    let body = body.trim();
    (!body.is_empty()).then(|| body.to_owned())
}

/// What the commit box writes in while it is empty.
pub fn commit_placeholder(repo: &GitRepository, hotkey: &str) -> String {
    match repo.operation {
        Some(
            operation @ (GitOperation::Merge | GitOperation::CherryPick | GitOperation::Revert),
        ) => format!("Message (empty keeps the {} message)", operation.as_str()),
        _ => format!(
            "Message ({hotkey}Enter to commit{})",
            repo.head
                .branch
                .as_ref()
                .map(|branch| format!(" on {branch}"))
                .unwrap_or_default()
        ),
    }
}

/// The menu of the commit button's arrow.
pub fn commit_box_menu(repo: &GitRepository, plan: &CommitPlan, busy: bool) -> Vec<MenuEntry> {
    let staged = repo
        .changes
        .iter()
        .any(|change| change.area == GitChangeArea::Staged);
    let changed = repo
        .changes
        .iter()
        .any(|change| change.area != GitChangeArea::Conflict);
    let can_push =
        repo.head.branch.is_some() && (repo.head.upstream.is_some() || remote_name(repo).is_some());
    let commit = |options: CommitOptions| Command::Commit {
        root: repo.root.clone(),
        options,
    };
    vec![
        MenuEntry::new(
            "Commit staged",
            commit(CommitOptions {
                all: false,
                ..Default::default()
            }),
        )
        .disabled(busy || !staged),
        MenuEntry::new(
            "Commit all",
            commit(CommitOptions {
                all: true,
                ..Default::default()
            }),
        )
        .disabled(busy || !changed || plan.disabled),
        MenuEntry::new(
            if repo.head.upstream.is_some() {
                "Commit and push"
            } else {
                "Commit and publish"
            },
            commit(CommitOptions {
                all: plan.all,
                push: true,
                ..Default::default()
            }),
        )
        .disabled(busy || plan.disabled || !can_push),
        MenuEntry::new(
            "Amend last commit",
            commit(CommitOptions {
                all: false,
                amend: true,
                ..Default::default()
            }),
        )
        .divider(true)
        .disabled(busy || repo.head.oid.is_none()),
        MenuEntry::new(
            "Undo last commit",
            act(repo, SourceControlAction::UndoCommit),
        )
        .disabled(busy || repo.commits.len() < 2),
    ]
}

/// A commit asked for without a message waits for one, unless it amends or the operation
/// under way brings its own.
pub fn commit_needs_message(repo: &GitRepository, message: &str, options: CommitOptions) -> bool {
    message.trim().is_empty() && !super::model::brings_own_message(repo.operation) && !options.amend
}

/// The commit the box asks git for.
pub fn commit_action(
    repo: &GitRepository,
    message: &str,
    options: CommitOptions,
) -> SourceControlAction {
    SourceControlAction::Commit {
        message: message.to_owned(),
        all: options.all,
        amend: options.amend,
        push: options.push,
        remote: if options.push && repo.head.upstream.is_none() {
            remote_name(repo).map(str::to_owned)
        } else {
            None
        },
    }
}

/// What is asked before changes are discarded, and what git is then told.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscardPlan {
    pub question: DiscardQuestion,
    /// Bringing one deleted file back loses nothing.
    pub destructive: bool,
    pub action: SourceControlAction,
}

/// `discard`: what was seen is what goes; a file that turned up since is left alone, unless
/// the list was cut off and there is no other way to name them all.
pub fn discard_plan(repo: &GitRepository, changes: &[GitFileChange]) -> Option<DiscardPlan> {
    let targets: Vec<GitFileChange> = changes
        .iter()
        .filter(|change| can_discard(change))
        .cloned()
        .collect();
    if targets.is_empty() {
        return None;
    }
    let mut question = discard_question(&targets);
    let restoring = targets.len() == 1 && targets[0].kind == GitChangeKind::Deleted;
    let everything = repo.truncated && targets.len() > 1;
    if everything {
        question
            .description
            .push_str(" Files changed beyond those listed are discarded too.");
    }
    let listed = discard_action(&targets);
    let action = match listed {
        SourceControlAction::Discard { tracked, untracked } if everything => {
            let all_or_none = |paths: GitPaths| {
                if paths.is_empty() {
                    GitPaths::List(Vec::new())
                } else {
                    GitPaths::All
                }
            };
            SourceControlAction::Discard {
                tracked: all_or_none(tracked),
                untracked: all_or_none(untracked),
            }
        }
        listed => listed,
    };
    Some(DiscardPlan {
        question,
        destructive: !restoring,
        action,
    })
}

/// A question with one way to agree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub description: String,
    pub confirm_label: String,
}

/// What is asked before a stash is made: a message, or none.
pub fn stash_question(untracked: bool) -> Question {
    Question {
        title: if untracked {
            "Stash all changes"
        } else {
            "Stash changes"
        }
        .to_owned(),
        description: if untracked {
            "Changes and the files git does not track are put away and the working tree is left clean."
        } else {
            "Changes to tracked files are put away; files git does not track stay."
        }
        .to_owned(),
        confirm_label: "Stash".to_owned(),
    }
}

pub const STASH_MESSAGE_LABEL: &str = "Message (optional)";

pub fn stash_action(untracked: bool, message: &str) -> SourceControlAction {
    SourceControlAction::Stash {
        untracked,
        message: (!message.trim().is_empty()).then(|| message.to_owned()),
    }
}

/// What is asked before an operation is aborted; a bisect is ended without asking.
pub fn abort_question(operation: GitOperation) -> Option<Question> {
    if operation == GitOperation::Bisect {
        return None;
    }
    let name = operation.as_str();
    Some(Question {
        title: format!("Abort the {name}?"),
        description: format!(
            "The repository goes back to where it was before the {name} started. Conflicts you resolved are lost."
        ),
        confirm_label: format!("Abort {name}"),
    })
}

pub fn drop_stash_question(stash: &GitStash) -> Question {
    Question {
        title: format!("Drop {}?", stash.reference),
        description: format!(
            "“{}” is deleted with the changes it holds. This cannot be undone.",
            stash.message
        ),
        confirm_label: "Drop stash".to_owned(),
    }
}

/// What the view says of an operation under way, and the buttons that end it.
pub fn operation_notice(repo: &GitRepository) -> Option<(String, Vec<NoticeAction>)> {
    let operation = repo.operation?;
    let actions = operation_actions(operation);
    let label = operation_label(operation);
    let conflicts = repo
        .changes
        .iter()
        .any(|change| change.area == GitChangeArea::Conflict);
    let text = if conflicts {
        format!("{label}: resolve the conflicts and stage them.")
    } else {
        format!("{label}.")
    };
    let mut buttons = Vec::new();
    if let Some(label) = actions.continue_label {
        buttons.push(NoticeAction::new(
            label,
            act(repo, SourceControlAction::Continue { operation }),
        ));
    }
    buttons.push(NoticeAction::new(
        actions.abort,
        Command::Abort {
            root: repo.root.clone(),
            operation,
        },
    ));
    Some((text, buttons))
}

/// What the view says of an action that did not work, and what can be done about it.
pub fn failure_notice(key: &str, failure: &ActionFailure) -> (String, Vec<NoticeAction>) {
    let summary = git_output_summary(&failure.output);
    let text = format!(
        "{}: {}",
        failure.title,
        if summary.is_empty() {
            "git gave no reason."
        } else {
            summary.as_str()
        }
    );
    let mut actions = Vec::new();
    if !failure.output.is_empty() {
        actions.push(NoticeAction::new(
            "Copy",
            copy(failure.output.clone(), "output"),
        ));
    }
    actions.push(NoticeAction::new(
        "Dismiss",
        Command::Dismiss {
            key: key.to_owned(),
        },
    ));
    (text, actions)
}

/// `scope.local && /^[A-Za-z]:/.test(root)`: the repository's paths are written with
/// backslashes.
pub fn windows_root(local: bool, root: &str) -> bool {
    let mut chars = root.chars();
    local && chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
}

#[cfg(test)]
mod tests {
    use muxus_core::source_control::{GitHead, GitRemote, SourceControlTarget};

    use super::*;
    use crate::features::source_control::model::{
        SourceControlHost, change_groups, commit_plan, working_diff,
    };

    const ROOT: &str = "/srv/app";

    fn repo() -> GitRepository {
        GitRepository {
            root: ROOT.into(),
            head: GitHead {
                branch: Some("main".into()),
                oid: Some("a".repeat(40)),
                upstream: Some("origin/main".into()),
                ahead: Some(2),
                behind: Some(1),
            },
            remotes: vec![GitRemote {
                name: "origin".into(),
                url: "https://git.example.net/app.git".into(),
            }],
            ..GitRepository::default()
        }
    }

    fn unpublished() -> GitRepository {
        let mut repo = repo();
        repo.head.upstream = None;
        repo.head.ahead = None;
        repo.head.behind = None;
        repo
    }

    fn change(path: &str, area: GitChangeArea, kind: GitChangeKind) -> GitFileChange {
        GitFileChange::new(path, area, kind)
    }

    fn modified(path: &str) -> GitFileChange {
        change(path, GitChangeArea::Unstaged, GitChangeKind::Modified)
    }

    fn staged(path: &str) -> GitFileChange {
        change(path, GitChangeArea::Staged, GitChangeKind::Modified)
    }

    fn untracked(path: &str) -> GitFileChange {
        change(path, GitChangeArea::Untracked, GitChangeKind::Untracked)
    }

    fn conflict(path: &str) -> GitFileChange {
        change(path, GitChangeArea::Conflict, GitChangeKind::Conflict)
    }

    fn stash() -> GitStash {
        GitStash {
            reference: "stash@{0}".into(),
            hash: "c".repeat(40),
            time: 1_000,
            message: "WIP on main: probes".into(),
        }
    }

    fn commit(hash: &str, refs: &[&str]) -> GitCommitSummary {
        GitCommitSummary {
            hash: hash.repeat(40),
            short_hash: hash.repeat(7),
            time: 1_000,
            author: "Dana Reyes".into(),
            refs: refs.iter().map(|name| (*name).to_owned()).collect(),
            subject: "Roll the image forward".into(),
        }
    }

    fn labels(items: &[MenuEntry]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    fn entry<'a>(items: &'a [MenuEntry], label: &str) -> &'a MenuEntry {
        items
            .iter()
            .find(|item| item.label == label)
            .unwrap_or_else(|| panic!("no entry {label:?} in {:?}", labels(items)))
    }

    fn act_on(action: SourceControlAction) -> Command {
        Command::Act {
            root: ROOT.into(),
            action,
        }
    }

    fn scope(local: bool) -> SourceControlScope {
        SourceControlScope {
            key: if local { "local" } else { "ssh:c1" }.into(),
            target: if local {
                SourceControlTarget::Local
            } else {
                SourceControlTarget::ssh("c1")
            },
            label: "web-01".into(),
            local,
            tab_id: "t1".into(),
            cwd: Some("/srv/app".into()),
            browsed: Some("/srv/other".into()),
            folders: vec!["/srv/app".into(), "/srv/other".into()],
            host: None,
        }
    }

    #[test]
    fn says_where_the_branch_stands() {
        assert_eq!(branch_summary(&repo()), "main ↑2 ↓1");
        let mut level = repo();
        level.head.ahead = Some(0);
        level.head.behind = None;
        assert_eq!(branch_summary(&level), "main");
        let mut detached = repo();
        detached.head.branch = None;
        detached.head.oid = Some("0123456789abcdef".into());
        assert_eq!(branch_summary(&detached), "0123456 (detached) ↑2 ↓1");
        assert_eq!(branch_summary(&GitRepository::default()), "no commits yet");
    }

    #[test]
    fn tells_a_repository_by_its_folder_its_upstream_and_its_remote() {
        assert_eq!(
            repository_tooltip(&repo()),
            vec![
                "/srv/app",
                "Tracking origin/main",
                "origin: https://git.example.net/app.git"
            ]
        );
        let mut alone = unpublished();
        alone.remotes.clear();
        assert_eq!(
            repository_tooltip(&alone),
            vec!["/srv/app", "No upstream branch"]
        );
        assert_eq!(remote_name(&alone), None);
        assert_eq!(remote_name(&unpublished()), Some("origin"));
    }

    #[test]
    fn a_repository_offers_what_its_branch_and_its_changes_allow() {
        let clean = repository_menu(&repo(), false);
        assert_eq!(
            labels(&clean),
            vec![
                "Pull",
                "Push",
                "Fetch",
                "Copy repository path",
                "Copy branch name",
                "Copy origin URL"
            ]
        );
        assert_eq!(
            entry(&clean, "Push").command,
            act_on(SourceControlAction::Push { remote: None })
        );
        assert!(entry(&clean, "Copy repository path").divider);
        assert_eq!(
            entry(&clean, "Copy origin URL").command,
            Command::Copy {
                text: "https://git.example.net/app.git".into(),
                what: "origin URL".into(),
            }
        );
        // While an action runs, another cannot start; copying still can.
        let busy = repository_menu(&repo(), true);
        for label in ["Pull", "Push", "Fetch"] {
            assert!(entry(&busy, label).disabled, "{label}");
        }
        assert!(!entry(&busy, "Copy branch name").disabled);

        // A branch that was never pushed is published to the repository's remote.
        let new = repository_menu(&unpublished(), false);
        assert_eq!(labels(&new)[..2], ["Publish branch to origin", "Fetch"]);
        assert_eq!(
            entry(&new, "Publish branch to origin").command,
            act_on(SourceControlAction::Push {
                remote: Some("origin".into())
            })
        );
        let mut alone = unpublished();
        alone.remotes.clear();
        assert_eq!(
            labels(&repository_menu(&alone, false)),
            vec!["Copy repository path", "Copy branch name"]
        );
    }

    #[test]
    fn a_repository_offers_to_stash_what_changed_and_to_pop_the_latest_stash() {
        let mut changed = repo();
        changed.changes = vec![modified("a.rs"), untracked("notes.md")];
        changed.stashes = vec![stash()];
        let menu = repository_menu(&changed, false);
        assert_eq!(
            labels(&menu)[3..7],
            [
                "Stash changes…",
                "Stash all, untracked files too…",
                "Pop latest stash",
                "Copy repository path"
            ]
        );
        assert!(entry(&menu, "Stash changes…").divider);
        assert!(!entry(&menu, "Pop latest stash").divider);
        assert_eq!(
            entry(&menu, "Stash all, untracked files too…").command,
            Command::Stash {
                root: ROOT.into(),
                untracked: true
            }
        );
        assert_eq!(
            entry(&menu, "Pop latest stash").command,
            act_on(SourceControlAction::StashPop {
                stash: GitStashRef {
                    reference: "stash@{0}".into(),
                    hash: "c".repeat(40),
                },
            })
        );
        // Without a file git does not track there is one way to stash; without changes the
        // stash starts the group.
        changed.changes = vec![modified("a.rs")];
        assert!(
            !labels(&repository_menu(&changed, false)).contains(&"Stash all, untracked files too…")
        );
        changed.changes.clear();
        let clean = repository_menu(&changed, false);
        assert!(!labels(&clean).contains(&"Stash changes…"));
        assert!(entry(&clean, "Pop latest stash").divider);
    }

    #[test]
    fn a_group_acts_on_all_of_its_changes() {
        let mut repo = repo();
        repo.changes = vec![
            conflict("both.rs"),
            staged("ready.rs"),
            modified("a.rs"),
            untracked("b.rs"),
        ];
        let groups = change_groups(&repo.changes);
        let offered: Vec<Vec<&str>> = groups
            .iter()
            .map(|group| {
                group_actions(&repo, group)
                    .iter()
                    .map(|action| action.label)
                    .collect()
            })
            .collect();
        assert_eq!(
            offered,
            vec![
                vec!["Mark all resolved (stage)"],
                vec!["Unstage all"],
                vec!["Discard all", "Stage all"]
            ]
        );
        let changes = &groups[2];
        let actions = group_actions(&repo, changes);
        assert_eq!(
            actions[1].command,
            act_on(SourceControlAction::Stage {
                paths: GitPaths::List(vec!["a.rs".into(), "b.rs".into()])
            })
        );
        assert_eq!(
            actions[0].command,
            Command::Discard {
                root: ROOT.into(),
                changes: changes.changes.clone()
            }
        );
        // A list that was cut off cannot name them all.
        repo.truncated = true;
        assert_eq!(
            group_actions(&repo, changes)[1].command,
            act_on(SourceControlAction::Stage {
                paths: GitPaths::All
            })
        );
        assert_eq!(
            paths_for(&repo, &changes.changes[..1]),
            GitPaths::List(vec!["a.rs".into()])
        );
        // A submodule is not discarded from outside.
        let mut module = modified("vendor/lib");
        module.submodule = true;
        repo.changes = vec![module];
        let groups = change_groups(&repo.changes);
        let only: Vec<&str> = group_actions(&repo, &groups[0])
            .iter()
            .map(|action| action.label)
            .collect();
        assert_eq!(only, vec!["Stage all"]);
    }

    #[test]
    fn a_changed_file_offers_what_its_area_allows() {
        let repo = repo();
        let offered = |change: &GitFileChange| -> (Vec<&'static str>, Vec<String>) {
            (
                change_actions(&repo, change)
                    .iter()
                    .map(|action| action.label)
                    .collect(),
                change_menu(&repo, change)
                    .iter()
                    .map(|item| item.label.clone())
                    .collect(),
            )
        };
        assert_eq!(
            offered(&modified("a.rs")),
            (
                vec!["Discard changes", "Stage"],
                vec!["Stage changes".to_owned(), "Discard changes…".to_owned()]
            )
        );
        assert_eq!(
            offered(&untracked("b.rs")),
            (
                vec!["Delete", "Stage"],
                vec!["Stage changes".to_owned(), "Delete file…".to_owned()]
            )
        );
        assert_eq!(
            offered(&staged("c.rs")),
            (vec!["Unstage"], vec!["Unstage changes".to_owned()])
        );
        assert_eq!(
            offered(&conflict("d.rs")),
            (
                vec!["Mark resolved (stage)"],
                vec!["Mark resolved (stage)".to_owned()]
            )
        );
        assert!(change_menu(&repo, &modified("a.rs"))[1].danger);
        assert_eq!(
            change_actions(&repo, &staged("c.rs"))[0].command,
            act_on(SourceControlAction::Unstage {
                paths: GitPaths::List(vec!["c.rs".into()])
            })
        );
    }

    #[test]
    fn a_changed_file_opens_before_it_is_acted_on_and_copies_its_path_last() {
        let repo = repo();
        let file = modified("src/main.rs");
        let menu = change_row_menu(
            ROOT,
            false,
            &file,
            Some(working_diff(&file)),
            true,
            change_menu(&repo, &file),
        );
        assert_eq!(
            labels(&menu),
            vec![
                "Open changes",
                "Open file",
                "Stage changes",
                "Discard changes…",
                "Copy path",
                "Copy relative path"
            ]
        );
        let dividers: Vec<bool> = menu.iter().map(|item| item.divider).collect();
        assert_eq!(dividers, vec![false, false, true, false, true, false]);
        assert_eq!(
            entry(&menu, "Open changes").command,
            Command::OpenDiff {
                root: ROOT.into(),
                request: working_diff(&file),
                keep: false,
            }
        );
        assert_eq!(
            entry(&menu, "Copy path").command,
            Command::Copy {
                text: "/srv/app/src/main.rs".into(),
                what: "path".into()
            }
        );
        assert_eq!(
            entry(&menu, "Copy relative path").command,
            Command::Copy {
                text: "src/main.rs".into(),
                what: "relative path".into()
            }
        );
        // A folder of files git does not track has nothing to compare and nothing to open.
        let folder = untracked("notes/");
        assert_eq!(
            labels(&change_row_menu(
                ROOT,
                false,
                &folder,
                None,
                false,
                Vec::new()
            )),
            vec!["Copy path", "Copy relative path"]
        );
    }

    #[test]
    fn stashes_and_commits_offer_what_can_be_done_with_them() {
        let mut repo = repo();
        repo.stashes = vec![stash()];
        repo.commits = vec![
            commit("a", &["HEAD -> main", "origin/main"]),
            commit("b", &[]),
        ];
        let menu = stash_menu(&repo, &"c".repeat(40));
        assert_eq!(
            labels(&menu),
            vec!["Apply stash", "Pop stash", "Drop stash…"]
        );
        assert!(menu[2].danger);
        assert_eq!(
            menu[2].command,
            Command::DropStash {
                root: ROOT.into(),
                stash: stash()
            }
        );
        assert!(stash_menu(&repo, "gone").is_empty());

        // Only the commit checked out can be taken back, and only while one is under it.
        assert_eq!(
            labels(&commit_menu(&repo, &"a".repeat(40), false)),
            vec!["Undo commit"]
        );
        assert!(commit_menu(&repo, &"a".repeat(40), true)[0].disabled);
        assert!(commit_menu(&repo, &"b".repeat(40), false).is_empty());
        repo.commits.truncate(1);
        assert!(commit_menu(&repo, &"a".repeat(40), false).is_empty());
    }

    #[test]
    fn a_commit_and_a_stash_read_as_one_line_with_what_is_known_of_them() {
        let now = 1_000_000 + 5 * 60 * 1000;
        let summary = commit("a", &["HEAD -> main", "origin/main", "HEAD"]);
        let entry = commit_entry(&summary, now);
        assert_eq!(entry.title, "Roll the image forward");
        assert_eq!(
            entry.meta,
            format!("aaaaaaa · Dana Reyes · {}", commit_age(1_000, now))
        );
        assert_eq!(entry.refs, vec!["main", "origin/main"]);
        let stashed = stash_entry(&stash(), now);
        assert_eq!(stashed.title, "WIP on main: probes");
        assert_eq!(
            stashed.meta,
            format!("stash@{{0}} · {}", commit_age(1_000, now))
        );
        assert!(stashed.refs.is_empty());

        let menu = history_menu(ROOT, &entry, commit_menu(&repo(), "x", false));
        assert_eq!(labels(&menu), vec!["Copy commit hash", "Copy message"]);
        assert_eq!(
            menu[0].command,
            Command::Copy {
                text: "a".repeat(40),
                what: "hash".into()
            }
        );
        assert_eq!(
            menu[1].command,
            Command::CopyMessage {
                root: ROOT.into(),
                hash: "a".repeat(40),
                title: "Roll the image forward".into(),
            }
        );
        assert_eq!(
            labels(&history_menu(ROOT, &stashed, Vec::new()))[0],
            "Copy stash hash"
        );
    }

    #[test]
    fn a_message_has_a_body_under_its_first_line() {
        assert_eq!(
            message_body("Subject\n\nWhy it was done.\nAnd how.\n"),
            Some("Why it was done.\nAnd how.".to_owned())
        );
        assert_eq!(message_body("Subject"), None);
        assert_eq!(message_body("Subject\n\n"), None);
    }

    #[test]
    fn the_commit_box_says_what_a_message_is_for() {
        assert_eq!(
            commit_placeholder(&repo(), "Ctrl+"),
            "Message (Ctrl+Enter to commit on main)"
        );
        let mut detached = repo();
        detached.head.branch = None;
        assert_eq!(
            commit_placeholder(&detached, "⌘"),
            "Message (⌘Enter to commit)"
        );
        let mut merging = repo();
        merging.operation = Some(GitOperation::Merge);
        assert_eq!(
            commit_placeholder(&merging, "Ctrl+"),
            "Message (empty keeps the merge message)"
        );
        merging.operation = Some(GitOperation::Rebase);
        assert_eq!(
            commit_placeholder(&merging, "Ctrl+"),
            "Message (Ctrl+Enter to commit on main)"
        );
    }

    #[test]
    fn the_commit_buttons_arrow_offers_every_way_to_commit() {
        let mut repo = repo();
        repo.changes = vec![staged("a.rs"), modified("b.rs")];
        repo.commits = vec![commit("a", &[]), commit("b", &[])];
        let plan = commit_plan(&repo.changes, repo.operation, "msg");
        let menu = commit_box_menu(&repo, &plan, false);
        assert_eq!(
            labels(&menu),
            vec![
                "Commit staged",
                "Commit all",
                "Commit and push",
                "Amend last commit",
                "Undo last commit"
            ]
        );
        assert!(menu.iter().all(|item| !item.disabled));
        assert!(menu[3].divider);
        assert_eq!(
            menu[2].command,
            Command::Commit {
                root: ROOT.into(),
                options: CommitOptions {
                    all: false,
                    amend: false,
                    push: true
                },
            }
        );
        assert!(
            commit_box_menu(&repo, &plan, true)
                .iter()
                .all(|item| item.disabled)
        );

        // Nothing staged: the button commits everything, and so does "and push".
        repo.changes = vec![modified("b.rs")];
        repo.commits.truncate(1);
        repo.head.upstream = None;
        let plan = commit_plan(&repo.changes, repo.operation, "msg");
        let menu = commit_box_menu(&repo, &plan, false);
        assert_eq!(menu[2].label, "Commit and publish");
        let disabled: Vec<bool> = menu.iter().map(|item| item.disabled).collect();
        assert_eq!(disabled, vec![true, false, false, false, true]);
        assert_eq!(
            menu[2].command,
            Command::Commit {
                root: ROOT.into(),
                options: CommitOptions {
                    all: true,
                    amend: false,
                    push: true
                },
            }
        );
        // No remote to publish to, and no commit to amend.
        repo.remotes.clear();
        repo.head.oid = None;
        let disabled: Vec<bool> = commit_box_menu(&repo, &plan, false)
            .iter()
            .map(|item| item.disabled)
            .collect();
        assert_eq!(disabled, vec![true, false, true, true, true]);
    }

    #[test]
    fn a_commit_waits_for_a_message_unless_one_is_there_already() {
        let plain = CommitOptions::default();
        let amend = CommitOptions {
            amend: true,
            ..plain
        };
        assert!(commit_needs_message(&repo(), "  \n", plain));
        assert!(!commit_needs_message(&repo(), "Fix it", plain));
        assert!(!commit_needs_message(&repo(), "", amend));
        let mut merging = repo();
        merging.operation = Some(GitOperation::Merge);
        assert!(!commit_needs_message(&merging, "", plain));
        merging.operation = Some(GitOperation::Rebase);
        assert!(commit_needs_message(&merging, "", plain));
    }

    #[test]
    fn a_commit_that_publishes_names_the_remote() {
        let push = CommitOptions {
            all: true,
            amend: false,
            push: true,
        };
        assert_eq!(
            commit_action(&repo(), "Fix it", push),
            SourceControlAction::Commit {
                message: "Fix it".into(),
                all: true,
                amend: false,
                push: true,
                remote: None,
            }
        );
        assert_eq!(
            commit_action(&unpublished(), "Fix it", push),
            SourceControlAction::Commit {
                message: "Fix it".into(),
                all: true,
                amend: false,
                push: true,
                remote: Some("origin".into()),
            }
        );
        assert_eq!(
            commit_action(&unpublished(), "Fix it", CommitOptions::default()),
            SourceControlAction::Commit {
                message: "Fix it".into(),
                all: false,
                amend: false,
                push: false,
                remote: None,
            }
        );
    }

    #[test]
    fn discarding_asks_first_and_takes_only_what_was_seen() {
        let mut repo = repo();
        // Nothing here can be thrown away.
        assert_eq!(
            discard_plan(&repo, &[staged("a.rs"), conflict("b.rs")]),
            None
        );

        let plan = discard_plan(
            &repo,
            &[staged("a.rs"), modified("b.rs"), untracked("c.rs")],
        )
        .expect("two of them can go");
        assert!(plan.destructive);
        assert_eq!(
            plan.action,
            SourceControlAction::Discard {
                tracked: GitPaths::List(vec!["b.rs".into()]),
                untracked: GitPaths::List(vec!["c.rs".into()]),
            }
        );
        assert_eq!(
            plan.question,
            discard_question(&[modified("b.rs"), untracked("c.rs")])
        );

        // Bringing one deleted file back loses nothing.
        let deleted = change("gone.rs", GitChangeArea::Unstaged, GitChangeKind::Deleted);
        let plan = discard_plan(&repo, &[deleted]).expect("it can be restored");
        assert!(!plan.destructive);
        assert_eq!(plan.question.confirm_label, "Restore file");

        // A list that was cut off: everything goes, and the question says so.
        repo.truncated = true;
        let plan = discard_plan(&repo, &[modified("a.rs"), modified("b.rs")]).expect("both go");
        assert!(
            plan.question
                .description
                .ends_with(" Files changed beyond those listed are discarded too.")
        );
        assert_eq!(
            plan.action,
            SourceControlAction::Discard {
                tracked: GitPaths::All,
                untracked: GitPaths::List(Vec::new()),
            }
        );
        // One file is still named.
        let plan = discard_plan(&repo, &[modified("a.rs")]).expect("it goes");
        assert_eq!(
            plan.action,
            SourceControlAction::Discard {
                tracked: GitPaths::List(vec!["a.rs".into()]),
                untracked: GitPaths::List(Vec::new()),
            }
        );
    }

    #[test]
    fn asks_before_what_cannot_be_taken_back() {
        assert_eq!(stash_question(false).title, "Stash changes");
        assert_eq!(
            stash_question(true),
            Question {
                title: "Stash all changes".into(),
                description: "Changes and the files git does not track are put away and the working tree is left clean.".into(),
                confirm_label: "Stash".into(),
            }
        );
        assert_eq!(
            stash_action(true, "  "),
            SourceControlAction::Stash {
                untracked: true,
                message: None
            }
        );
        assert_eq!(
            stash_action(false, "probes"),
            SourceControlAction::Stash {
                untracked: false,
                message: Some("probes".into())
            }
        );
        assert_eq!(
            abort_question(GitOperation::CherryPick),
            Some(Question {
                title: "Abort the cherry-pick?".into(),
                description: "The repository goes back to where it was before the cherry-pick started. Conflicts you resolved are lost.".into(),
                confirm_label: "Abort cherry-pick".into(),
            })
        );
        // Ending a bisect loses nothing.
        assert_eq!(abort_question(GitOperation::Bisect), None);
        assert_eq!(
            drop_stash_question(&stash()),
            Question {
                title: "Drop stash@{0}?".into(),
                description: "“WIP on main: probes” is deleted with the changes it holds. This cannot be undone.".into(),
                confirm_label: "Drop stash".into(),
            }
        );
    }

    #[test]
    fn says_what_is_under_way_and_how_to_end_it() {
        assert_eq!(operation_notice(&repo()), None);
        let mut merging = repo();
        merging.operation = Some(GitOperation::Merge);
        merging.changes = vec![conflict("both.rs")];
        let (text, buttons) = operation_notice(&merging).expect("a merge is under way");
        assert_eq!(text, "Merging: resolve the conflicts and stage them.");
        assert_eq!(
            buttons,
            vec![NoticeAction::new(
                "Abort merge",
                Command::Abort {
                    root: ROOT.into(),
                    operation: GitOperation::Merge
                }
            )]
        );
        let mut rebasing = repo();
        rebasing.operation = Some(GitOperation::Rebase);
        let (text, buttons) = operation_notice(&rebasing).expect("a rebase is under way");
        assert_eq!(text, "Rebasing.");
        assert_eq!(
            buttons,
            vec![
                NoticeAction::new(
                    "Continue",
                    act_on(SourceControlAction::Continue {
                        operation: GitOperation::Rebase
                    })
                ),
                NoticeAction::new(
                    "Abort rebase",
                    Command::Abort {
                        root: ROOT.into(),
                        operation: GitOperation::Rebase
                    }
                ),
            ]
        );
    }

    #[test]
    fn says_why_an_action_failed_in_gits_own_words() {
        let failure = ActionFailure {
            title: "Push failed".into(),
            output: "To example\n ! [rejected] main -> main (fetch first)\nerror: failed to push some refs\nhint: fetch first".into(),
        };
        let (text, actions) = failure_notice("local|/srv/app", &failure);
        assert_eq!(text, "Push failed: failed to push some refs");
        assert_eq!(
            actions,
            vec![
                NoticeAction::new(
                    "Copy",
                    Command::Copy {
                        text: failure.output.clone(),
                        what: "output".into()
                    }
                ),
                NoticeAction::new(
                    "Dismiss",
                    Command::Dismiss {
                        key: "local|/srv/app".into()
                    }
                ),
            ]
        );
        let silent = ActionFailure {
            title: "Fetch failed".into(),
            output: String::new(),
        };
        let (text, actions) = failure_notice("k", &silent);
        assert_eq!(text, "Fetch failed: git gave no reason.");
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn a_session_copies_its_folders_and_turns_its_host_off() {
        let menu = session_menu(&scope(false), true);
        assert_eq!(
            labels(&menu),
            vec![
                "Copy terminal folder",
                "Copy file browser folder",
                "Turn off for this host"
            ]
        );
        assert_eq!(
            menu[1].command,
            Command::Copy {
                text: "/srv/other".into(),
                what: "folder path".into()
            }
        );
        assert_eq!(menu[2].command, Command::TurnOffHost);
        // This computer is never turned off, and a host that is off already is not asked.
        assert_eq!(session_menu(&scope(true), true).len(), 2);
        assert_eq!(session_menu(&scope(false), false).len(), 2);
    }

    #[test]
    fn says_whose_choice_keeps_git_from_a_host() {
        let mut scope = scope(false);
        assert_eq!(
            off_notice(&scope, false),
            "Source control is off for SSH hosts."
        );
        // Settings read SSH hosts, so this one is off by a choice of its own.
        assert_eq!(
            off_notice(&scope, true),
            "Source control is off for web-01."
        );
        scope.host = Some(SourceControlHost {
            key: "ssh:web-01".into(),
            label: "Web one".into(),
            choice: Some(false),
            record: None,
        });
        assert_eq!(
            off_notice(&scope, false),
            "Source control is off for Web one."
        );
    }

    #[test]
    fn says_what_is_missing_where_there_is_nothing_to_show() {
        assert_eq!(no_repository(1), "This folder is not in a git repository.");
        assert_eq!(no_repository(2), "Neither folder is in a git repository.");
        assert_eq!(no_git(true), "git is not installed on this computer.");
        assert_eq!(no_git(false), "git is not installed on this host.");
    }

    #[test]
    fn a_drive_letter_marks_a_windows_repository_of_this_computer() {
        assert!(windows_root(true, "C:\\work\\app"));
        assert!(windows_root(true, "d:/work"));
        assert!(!windows_root(false, "C:\\work\\app"));
        assert!(!windows_root(true, "/srv/app"));
        assert!(!windows_root(true, ""));
    }
}
