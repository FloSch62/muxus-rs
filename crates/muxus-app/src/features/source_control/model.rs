//! Source control as the window knows it (`client/src/source-control.ts`): the session the
//! view follows and the folders git is asked about, the changes of a repository as they are
//! grouped and named, the two versions a change compares, and what each button does.

use std::collections::HashSet;

use muxus_core::js::{js_trim, js_trim_start, utf16_len};
use muxus_core::local_files::local_native_path;
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitFileVersion, GitHead, GitOperation, GitPaths,
    GitRemote, SourceControlAction, SourceControlActionKind, SourceControlStatusResponse,
    SourceControlTarget,
};
use muxus_ui::theme::Status;
use serde::{Deserialize, Serialize};

use crate::model::{ProfileKind, SessionProfile};
use crate::state::tab_titles::tab_title;
use crate::state::tabs::{TabStatus, TerminalTab};
use crate::util::locale_compare;

/// The source control view follows the session in front: the git repositories of where its
/// terminal is and where its file browser was left, as VS Code shows its workspace's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlScope {
    /// The host's cache key: `local`, or `ssh:<connId>`; sessions to one host share what was
    /// read.
    pub key: String,
    pub target: SourceControlTarget,
    /// The session's name.
    pub label: String,
    pub local: bool,
    /// The session followed.
    pub tab_id: String,
    /// Where its terminal is, as the shell last said.
    pub cwd: Option<String>,
    /// Where its file browser is, when that is another folder.
    pub browsed: Option<String>,
    /// Both, each once: what git is asked about.
    pub folders: Vec<String>,
    /// The SSH host, across connections; absent for this computer.
    pub host: Option<SourceControlHost>,
}

/// Where a host's own source control setting is kept.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SourceControlHostRecord {
    Ssh { alias: String },
    Profile { id: String },
}

/// An SSH host as source control knows it across connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceControlHost {
    /// The sidebar host's key, or `target:<target>` for an address typed.
    pub key: String,
    pub label: String,
    /// The host's own choice (`override`); absent follows Settings.
    pub choice: Option<bool>,
    /// The sidebar host that keeps the choice; absent for an address typed, which Settings
    /// lists instead.
    pub record: Option<SourceControlHostRecord>,
}

/// Whether git runs for a scope: this computer always, a host by its own choice, else by
/// Settings.
pub fn scope_enabled(
    local: bool,
    host: Option<&SourceControlHost>,
    remote: bool,
    off_keys: &HashSet<String>,
) -> bool {
    if local {
        return true;
    }
    if let Some(choice) = host.and_then(|host| host.choice) {
        return choice;
    }
    if host.is_some_and(|host| host.record.is_some()) {
        return remote;
    }
    remote && !off_keys.contains(host.map_or("", |host| host.key.as_str()))
}

/// What the view reads of a tab (`ScopeTab`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeTab {
    pub id: String,
    pub profile: Option<SessionProfile>,
    pub conn_id: Option<String>,
    pub status: TabStatus,
    /// Where the terminal is (`terminalCwd`).
    pub terminal_cwd: Option<String>,
    /// Where the file browser was left (`sftpPlace.path`), as the browser writes paths.
    pub browsed: Option<String>,
    /// What the tab is called on screen (`tabTitle`).
    pub label: String,
}

impl ScopeTab {
    pub fn of(tab: &TerminalTab) -> Self {
        Self {
            id: tab.id.clone(),
            profile: tab.profile.clone(),
            conn_id: tab.conn_id.clone(),
            status: tab.status,
            terminal_cwd: tab.terminal_cwd.clone(),
            browsed: tab.sftp_place.as_ref().map(|place| place.path.clone()),
            label: tab_title(tab).to_owned(),
        }
    }

    fn kind(&self) -> Option<ProfileKind> {
        self.profile.as_ref().map(SessionProfile::kind)
    }
}

/// A local shell, or an SSH session while it is connected: what the view can follow.
pub fn is_source_control_session(tab: &ScopeTab) -> bool {
    match tab.kind() {
        Some(ProfileKind::Local) => true,
        Some(ProfileKind::Ssh) => {
            tab.conn_id.as_deref().is_some_and(|id| !id.is_empty())
                && tab.status == TabStatus::Connected
        }
        _ => false,
    }
}

/// The session the view follows: the active tab when it is one, else the one followed before
/// while it lasts, so a settings page or a remote desktop in front leaves the view where it
/// was.
pub fn followed_session_id(
    tabs: &[ScopeTab],
    active_id: Option<&str>,
    previous_id: Option<&str>,
) -> Option<String> {
    let session = |id: Option<&str>| {
        let id = id.filter(|id| !id.is_empty())?;
        let tab = tabs.iter().find(|candidate| candidate.id == id)?;
        is_source_control_session(tab).then(|| tab.id.clone())
    };
    session(active_id).or_else(|| session(previous_id))
}

/// The host and folders of one session; `None` for a tab the view cannot follow. `host_of`
/// names the host a session is connected to, as the sidebar knows it.
pub fn session_scope(
    tab: &ScopeTab,
    windows: bool,
    host_of: impl FnOnce(&SessionProfile) -> Option<SourceControlHost>,
) -> Option<SourceControlScope> {
    if !is_source_control_session(tab) {
        return None;
    }
    let profile = tab.profile.as_ref()?;
    let local = profile.kind() == ProfileKind::Local;
    let cwd = tab.terminal_cwd.clone().filter(|cwd| !cwd.is_empty());
    let place = tab.browsed.as_deref().filter(|place| !place.is_empty());
    let browsed_path = match place {
        Some(place) if local => local_native_path(place, windows),
        other => other.map(str::to_owned),
    };
    let browsed = browsed_path.filter(|path| !path.is_empty() && Some(path) != cwd.as_ref());
    let folders: Vec<String> = cwd.iter().chain(browsed.iter()).cloned().collect();
    let label = tab.label.clone();
    if local {
        return Some(SourceControlScope {
            key: "local".into(),
            target: SourceControlTarget::Local,
            label,
            local: true,
            tab_id: tab.id.clone(),
            cwd,
            browsed,
            folders,
            host: None,
        });
    }
    let conn_id = tab.conn_id.clone()?;
    let target = match profile {
        SessionProfile::Ssh(ssh) => ssh.target.as_str(),
        _ => "",
    };
    let host = host_of(profile).unwrap_or_else(|| SourceControlHost {
        key: format!("target:{target}"),
        label: label.clone(),
        choice: None,
        record: None,
    });
    Some(SourceControlScope {
        key: format!("ssh:{conn_id}"),
        target: SourceControlTarget::ssh(conn_id),
        label,
        local: false,
        tab_id: tab.id.clone(),
        cwd,
        browsed,
        folders,
        host: Some(host),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeGroupId {
    Conflict,
    Staged,
    Changes,
}

impl ChangeGroupId {
    /// The id as it is written into fold keys.
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeGroupId::Conflict => "conflict",
            ChangeGroupId::Staged => "staged",
            ChangeGroupId::Changes => "changes",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeGroup {
    pub id: ChangeGroupId,
    pub label: &'static str,
    pub changes: Vec<GitFileChange>,
}

/// As VS Code groups them: conflicts, then what is staged, then everything else.
pub fn change_groups(changes: &[GitFileChange]) -> Vec<ChangeGroup> {
    let of = |areas: &[GitChangeArea]| {
        let mut group: Vec<GitFileChange> = changes
            .iter()
            .filter(|change| areas.contains(&change.area))
            .cloned()
            .collect();
        group.sort_by(|a, b| locale_compare(&a.path, &b.path));
        group
    };
    [
        ChangeGroup {
            id: ChangeGroupId::Conflict,
            label: "Merge conflicts",
            changes: of(&[GitChangeArea::Conflict]),
        },
        ChangeGroup {
            id: ChangeGroupId::Staged,
            label: "Staged changes",
            changes: of(&[GitChangeArea::Staged]),
        },
        ChangeGroup {
            id: ChangeGroupId::Changes,
            label: "Changes",
            changes: of(&[GitChangeArea::Unstaged, GitChangeArea::Untracked]),
        },
    ]
    .into_iter()
    .filter(|group| !group.changes.is_empty())
    .collect()
}

/// The one-letter mark VS Code shows beside a changed file.
pub fn change_letter(kind: GitChangeKind) -> &'static str {
    match kind {
        GitChangeKind::Modified => "M",
        GitChangeKind::Added => "A",
        GitChangeKind::Deleted => "D",
        GitChangeKind::Renamed => "R",
        GitChangeKind::Copied => "C",
        GitChangeKind::TypeChanged => "T",
        GitChangeKind::Untracked => "U",
        GitChangeKind::Conflict => "!",
    }
}

fn kind_name(kind: GitChangeKind) -> &'static str {
    match kind {
        GitChangeKind::Modified => "Modified",
        GitChangeKind::Added => "Added",
        GitChangeKind::Deleted => "Deleted",
        GitChangeKind::Renamed => "Renamed",
        GitChangeKind::Copied => "Copied",
        GitChangeKind::TypeChanged => "Type changed",
        GitChangeKind::Untracked => "Untracked",
        GitChangeKind::Conflict => "Conflict",
    }
}

pub fn change_description(change: &GitFileChange) -> String {
    let what = match change.conflict.as_deref().filter(|words| !words.is_empty()) {
        Some(words) if change.kind == GitChangeKind::Conflict => format!("Conflict: {words}"),
        _ => kind_name(change.kind).to_owned(),
    };
    let place = if change.area == GitChangeArea::Staged {
        " (staged)"
    } else {
        ""
    };
    let from = match change.orig_path.as_deref().filter(|path| !path.is_empty()) {
        Some(path) => format!(" from {path}"),
        None => String::new(),
    };
    format!("{what}{place}{from}")
}

/// The theme color a change's mark is drawn in.
pub fn change_color(kind: GitChangeKind) -> Status {
    match kind {
        GitChangeKind::Added | GitChangeKind::Untracked => Status::Success,
        GitChangeKind::Deleted | GitChangeKind::Conflict => Status::Error,
        GitChangeKind::Renamed | GitChangeKind::Copied => Status::Info,
        _ => Status::Warning,
    }
}

/// A path's file name and the folder it is in. A folder of untracked files keeps its slash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangePath {
    pub name: String,
    pub dir: String,
}

pub fn split_change_path(path: &str) -> ChangePath {
    let folder = path.ends_with('/');
    let trimmed = if folder {
        &path[..path.len() - 1]
    } else {
        path
    };
    let (dir, name) = match trimmed.rfind('/') {
        Some(slash) => (&trimmed[..slash], &trimmed[slash + 1..]),
        None => ("", trimmed),
    };
    ChangePath {
        name: format!("{name}{}", if folder { "/" } else { "" }),
        dir: dir.to_owned(),
    }
}

/// A file of the repository as the system it is on writes paths.
pub fn repository_file_path(root: &str, path: &str, windows_local: bool) -> String {
    let root = root.trim_end_matches(['\\', '/']);
    let path = path.strip_suffix('/').unwrap_or(path);
    let joined = format!("{root}/{path}");
    if windows_local {
        joined.replace('/', "\\")
    } else {
        joined
    }
}

/// One side of a comparison: which version, and what it is called.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiffSide {
    pub path: String,
    pub version: GitFileVersion,
    pub label: String,
}

/// The two versions a comparison shows. The fields are in the order the TypeScript writes
/// them, which the name of a comparison's editor tab is made of.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DiffRequest {
    pub title: String,
    /// Nothing on that side: a file added, or deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<DiffSide>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<DiffSide>,
}

/// Whether a change has two texts to compare: not a folder of untracked files, not a
/// submodule.
pub fn can_diff(change: &GitFileChange) -> bool {
    !change.path.ends_with('/') && !change.submodule
}

fn side(path: &str, version: GitFileVersion, name: &str) -> Option<DiffSide> {
    Some(DiffSide {
        path: path.to_owned(),
        version,
        label: format!("{path} · {name}"),
    })
}

/// The two versions a change in the working state compares, as VS Code does: a staged change
/// is the commit against the index, an unstaged one the index against the working tree, a
/// conflict the commit against the working tree.
pub fn working_diff(change: &GitFileChange) -> DiffRequest {
    let name = split_change_path(&change.path).name;
    let path = change.path.as_str();
    let from = change.orig_path.as_deref().unwrap_or(path);
    let added = change.kind == GitChangeKind::Added;
    let deleted = change.kind == GitChangeKind::Deleted;
    match change.area {
        GitChangeArea::Staged => DiffRequest {
            title: format!("{name} (staged)"),
            original: (!added)
                .then(|| side(from, GitFileVersion::head(), "HEAD"))
                .flatten(),
            modified: (!deleted)
                .then(|| side(path, GitFileVersion::index(), "Index"))
                .flatten(),
        },
        GitChangeArea::Unstaged => DiffRequest {
            title: format!("{name} (working tree)"),
            original: (!added)
                .then(|| side(path, GitFileVersion::index(), "Index"))
                .flatten(),
            modified: (!deleted)
                .then(|| side(path, GitFileVersion::Worktree, "Working tree"))
                .flatten(),
        },
        GitChangeArea::Untracked => DiffRequest {
            title: format!("{name} (untracked)"),
            original: None,
            modified: side(path, GitFileVersion::Worktree, "Working tree"),
        },
        GitChangeArea::Conflict => DiffRequest {
            title: format!("{name} (conflict)"),
            original: side(path, GitFileVersion::head(), "HEAD"),
            modified: side(path, GitFileVersion::Worktree, "Working tree"),
        },
    }
}

/// The first seven characters of a hash.
pub fn short_hash(hash: &str) -> String {
    hash.chars().take(7).collect()
}

/// A file a commit changed, against the commit's first parent.
pub fn commit_diff(change: &GitFileChange, hash: &str, parent: Option<&str>) -> DiffRequest {
    let name = split_change_path(&change.path).name;
    let path = change.path.as_str();
    let from = change.orig_path.as_deref().unwrap_or(path);
    let short = short_hash(hash);
    let parent = parent.filter(|parent| !parent.is_empty());
    DiffRequest {
        title: format!("{name} ({short})"),
        original: parent
            .filter(|_| change.kind != GitChangeKind::Added)
            .and_then(|parent| side(from, GitFileVersion::rev(parent), &short_hash(parent))),
        modified: (change.kind != GitChangeKind::Deleted)
            .then(|| side(path, GitFileVersion::rev(hash), &short))
            .flatten(),
    }
}

/// `Intl.RelativeTimeFormat` with `numeric: 'auto'` and `style: 'short'`, in English, for a
/// time that many units ago.
fn relative_short(count: u64, unit: RelativeUnit) -> String {
    use RelativeUnit as Unit;
    match (count, unit) {
        (1, Unit::Year) => "last yr.".into(),
        (1, Unit::Month) => "last mo.".into(),
        (1, Unit::Week) => "last wk.".into(),
        (1, Unit::Day) => "yesterday".into(),
        (count, Unit::Year) => format!("{count} yr. ago"),
        (count, Unit::Month) => format!("{count} mo. ago"),
        (count, Unit::Week) => format!("{count} wk. ago"),
        (count, Unit::Day) => format!("{count} days ago"),
        (count, Unit::Hour) => format!("{count} hr. ago"),
        (count, Unit::Minute) => format!("{count} min. ago"),
    }
}

#[derive(Clone, Copy)]
enum RelativeUnit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
}

const UNITS: [(RelativeUnit, f64); 6] = [
    (RelativeUnit::Year, 365. * 24. * 3600.),
    (RelativeUnit::Month, 30. * 24. * 3600.),
    (RelativeUnit::Week, 7. * 24. * 3600.),
    (RelativeUnit::Day, 24. * 3600.),
    (RelativeUnit::Hour, 3600.),
    (RelativeUnit::Minute, 60.),
];

/// How long ago a commit was made, as short as it can be said. `seconds` is the commit's
/// time, `now_ms` the time now in milliseconds, both since the epoch.
pub fn commit_age(seconds: i64, now_ms: i64) -> String {
    let elapsed = (now_ms as f64 / 1000. - seconds as f64).max(0.);
    for (unit, size) in UNITS {
        if elapsed >= size {
            return relative_short((elapsed / size).floor() as u64, unit);
        }
    }
    "now".into()
}

/// The time now, as `commit_age` takes it.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// A short word for what the repository is in the middle of.
pub fn operation_label(operation: GitOperation) -> &'static str {
    match operation {
        GitOperation::Merge => "Merging",
        GitOperation::Rebase => "Rebasing",
        GitOperation::CherryPick => "Cherry-picking",
        GitOperation::Revert => "Reverting",
        GitOperation::Bisect => "Bisecting",
    }
}

/// The repository's changed files, all areas counted once per path.
pub fn changed_file_count(changes: &[GitFileChange]) -> usize {
    changes
        .iter()
        .map(|change| change.path.as_str())
        .collect::<HashSet<_>>()
        .len()
}

/// A path shared by two repositories counts once in each.
pub fn source_control_count(status: &SourceControlStatusResponse) -> usize {
    status
        .repositories()
        .iter()
        .map(|repo| changed_file_count(&repo.changes))
        .sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineTotals {
    pub additions: u64,
    pub deletions: u64,
}

/// Sum a repository's staged and unstaged diffs where Git counted lines.
pub fn line_totals(changes: &[GitFileChange]) -> Option<LineTotals> {
    let mut totals = LineTotals {
        additions: 0,
        deletions: 0,
    };
    let mut counted = false;
    for change in changes {
        if change.binary || (change.additions.is_none() && change.deletions.is_none()) {
            continue;
        }
        counted = true;
        totals.additions += u64::from(change.additions.unwrap_or(0));
        totals.deletions += u64::from(change.deletions.unwrap_or(0));
    }
    counted.then_some(totals)
}

/// The remote a repository is mostly used with: the one its branch tracks, else `origin`,
/// else the first. Remotes added for one pull request, as editors do for a contributor's
/// fork, sort first by name and would otherwise be taken for the repository's own.
pub fn preferred_remote<'a>(head: &GitHead, remotes: &'a [GitRemote]) -> Option<&'a GitRemote> {
    if let Some(upstream) = head.upstream.as_deref().filter(|name| !name.is_empty()) {
        // A remote's name may itself hold a slash, so the longest that fits wins.
        let mut tracked: Option<&GitRemote> = None;
        for remote in remotes {
            if upstream.starts_with(&format!("{}/", remote.name))
                && tracked.is_none_or(|best| utf16_len(&remote.name) > utf16_len(&best.name))
            {
                tracked = Some(remote);
            }
        }
        if tracked.is_some() {
            return tracked;
        }
    }
    remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .or_else(|| remotes.first())
}

/// A comparison open as an editor tab beside a session's files.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DiffTab {
    pub target: SourceControlTarget,
    pub root: String,
    pub request: DiffRequest,
}

const DIFF_TAB_PREFIX: &str = "git-diff:";

/// The editor path a comparison is opened under. Files are opened by absolute path, so the
/// prefix never names one; the same comparison opened again is the same tab.
pub fn diff_tab_path(tab: &DiffTab) -> String {
    let json = serde_json::to_string(&(&tab.target, &tab.root, &tab.request)).unwrap_or_default();
    format!("{DIFF_TAB_PREFIX}{json}")
}

pub fn is_diff_tab_path(path: &str) -> bool {
    path.starts_with(DIFF_TAB_PREFIX)
}

/// The comparison an editor path names, or `None` for a file.
pub fn parse_diff_tab_path(path: &str) -> Option<DiffTab> {
    let json = path.strip_prefix(DIFF_TAB_PREFIX)?;
    let (target, root, request): (SourceControlTarget, String, DiffRequest) =
        serde_json::from_str(json).ok()?;
    Some(DiffTab {
        target,
        root,
        request,
    })
}

/// The file a comparison shows, for its icon: the changed side, else the one before.
pub fn diff_tab_file(tab: &DiffTab) -> &str {
    tab.request
        .modified
        .as_ref()
        .or(tab.request.original.as_ref())
        .map_or("", |side| side.path.as_str())
}

// --- actions -----------------------------------------------------------------------------

/// A change that `+` takes into the index: one not staged, a new file, or a conflict to mark
/// resolved.
pub fn can_stage(change: &GitFileChange) -> bool {
    matches!(
        change.area,
        GitChangeArea::Unstaged | GitChangeArea::Untracked | GitChangeArea::Conflict
    )
}

pub fn can_unstage(change: &GitFileChange) -> bool {
    change.area == GitChangeArea::Staged
}

/// A change that can be thrown away: one not staged, or a file git does not track. A
/// submodule is its own repository.
pub fn can_discard(change: &GitFileChange) -> bool {
    matches!(
        change.area,
        GitChangeArea::Unstaged | GitChangeArea::Untracked
    ) && !change.submodule
}

/// The paths an action on these changes names: a rename by both its names, so it moves as
/// one.
pub fn change_paths<'a>(changes: impl IntoIterator<Item = &'a GitFileChange>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for change in changes {
        let both = [
            Some(change.path.as_str()),
            change.orig_path.as_deref().filter(|path| !path.is_empty()),
        ];
        for path in both.into_iter().flatten() {
            if seen.insert(path.to_owned()) {
                paths.push(path.to_owned());
            }
        }
    }
    paths
}

/// Throwing changes away: tracked files back to what is staged, untracked ones deleted.
pub fn discard_action(changes: &[GitFileChange]) -> SourceControlAction {
    let of = |area: GitChangeArea| {
        GitPaths::List(change_paths(
            changes.iter().filter(|change| change.area == area),
        ))
    };
    SourceControlAction::Discard {
        tracked: of(GitChangeArea::Unstaged),
        untracked: of(GitChangeArea::Untracked),
    }
}

/// What discarding will do, asked before it is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscardQuestion {
    pub title: String,
    pub description: String,
    pub confirm_label: &'static str,
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// What discarding these changes will do, asked before it is done.
pub fn discard_question(changes: &[GitFileChange]) -> DiscardQuestion {
    let tracked = changes
        .iter()
        .filter(|change| change.area == GitChangeArea::Unstaged)
        .count();
    let untracked = changes
        .iter()
        .filter(|change| change.area == GitChangeArea::Untracked)
        .count();
    let lost = "This cannot be undone.";
    if let [change] = changes {
        let name = split_change_path(&change.path).name;
        if change.area == GitChangeArea::Untracked {
            return if change.path.ends_with('/') {
                DiscardQuestion {
                    title: format!("Delete the folder “{name}”?"),
                    description: format!(
                        "git does not track it, so it is deleted with everything in it. {lost}"
                    ),
                    confirm_label: "Delete folder",
                }
            } else {
                DiscardQuestion {
                    title: format!("Delete “{name}”?"),
                    description: format!("git does not track it, so it is deleted. {lost}"),
                    confirm_label: "Delete file",
                }
            };
        }
        let deleted = change.kind == GitChangeKind::Deleted;
        return DiscardQuestion {
            title: format!("Discard the changes to “{name}”?"),
            description: if deleted {
                "The file is brought back as it is staged, or as it was in the last commit.".into()
            } else {
                format!("It goes back to what is staged, or to the last commit. {lost}")
            },
            confirm_label: if deleted {
                "Restore file"
            } else {
                "Discard changes"
            },
        };
    }
    let mut parts = Vec::new();
    if tracked > 0 {
        parts.push(format!(
            "{} {} back to what is staged, or to the last commit.",
            count(tracked, "file"),
            if tracked == 1 { "goes" } else { "go" }
        ));
    }
    if untracked > 0 {
        parts.push(format!(
            "{} git does not track {} deleted.",
            count(untracked, "file"),
            if untracked == 1 { "is" } else { "are" }
        ));
    }
    DiscardQuestion {
        title: format!("Discard {}?", count(changes.len(), "change")),
        description: format!("{} {lost}", parts.join(" ")),
        confirm_label: "Discard all",
    }
}

/// Whether the operation under way brings its own commit message, which an empty box keeps.
pub fn brings_own_message(operation: Option<GitOperation>) -> bool {
    matches!(
        operation,
        Some(GitOperation::Merge | GitOperation::CherryPick | GitOperation::Revert)
    )
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitPlan {
    pub all: bool,
    pub label: &'static str,
    pub disabled: bool,
    pub needs_message: bool,
    pub hint: &'static str,
}

/// What the commit button does: commit what is staged, or, with nothing staged, every
/// change. It stays clickable without a message, which it then asks for.
pub fn commit_plan(
    changes: &[GitFileChange],
    operation: Option<GitOperation>,
    message: &str,
) -> CommitPlan {
    let staged = changes
        .iter()
        .any(|change| change.area == GitChangeArea::Staged);
    let changed = changes
        .iter()
        .any(|change| change.area != GitChangeArea::Conflict);
    let conflicts = changes
        .iter()
        .any(|change| change.area == GitChangeArea::Conflict);
    // A merge, cherry-pick or revert brings its own message, which an empty box keeps.
    let own_message = brings_own_message(operation);
    let all = !staged && changed && !own_message;
    let empty = js_trim(message).is_empty();
    let nothing = !staged && !changed && !own_message;
    let hint = if conflicts {
        "Resolve the conflicts and stage the files first."
    } else if nothing {
        "There is nothing to commit."
    } else if all {
        "Nothing is staged: every change is staged and committed, files git does not track included."
    } else {
        "Commit the staged changes."
    };
    CommitPlan {
        all,
        label: if all { "Commit all" } else { "Commit" },
        disabled: conflicts || nothing,
        needs_message: empty && !own_message,
        hint,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlan {
    pub action: SourceControlAction,
    pub label: String,
    pub hint: String,
}

/// The button a clean repository shows: bring its branch and upstream together.
pub fn sync_plan(head: &GitHead, remote: Option<&str>) -> Option<SyncPlan> {
    let branch = head.branch.as_deref().filter(|branch| !branch.is_empty())?;
    let Some(upstream) = head.upstream.as_deref().filter(|name| !name.is_empty()) else {
        let remote = remote.filter(|remote| !remote.is_empty())?;
        return Some(SyncPlan {
            action: SourceControlAction::Push {
                remote: Some(remote.to_owned()),
            },
            label: "Publish branch".into(),
            hint: format!("Push {branch} to {remote} and track it there."),
        });
    };
    let ahead = head.ahead.unwrap_or(0) as usize;
    let behind = head.behind.unwrap_or(0) as usize;
    if ahead > 0 && behind > 0 {
        return Some(SyncPlan {
            action: SourceControlAction::Sync,
            label: format!("Sync ↓{behind} ↑{ahead}"),
            hint: format!(
                "Pull {} from {upstream}, then push {}.",
                count(behind, "commit"),
                count(ahead, "commit")
            ),
        });
    }
    if ahead > 0 {
        return Some(SyncPlan {
            action: SourceControlAction::Push { remote: None },
            label: format!("Push ↑{ahead}"),
            hint: format!("Push {} to {upstream}.", count(ahead, "commit")),
        });
    }
    if behind > 0 {
        return Some(SyncPlan {
            action: SourceControlAction::Pull,
            label: format!("Pull ↓{behind}"),
            hint: format!("Pull {} from {upstream}.", count(behind, "commit")),
        });
    }
    None
}

/// What is said while an action that takes a while runs; quick ones say nothing.
pub fn action_progress(action: &SourceControlAction) -> Option<&'static str> {
    match action {
        SourceControlAction::Commit { push: true, .. } => Some("Committing and pushing…"),
        SourceControlAction::Commit { .. } => Some("Committing…"),
        SourceControlAction::Fetch => Some("Fetching…"),
        SourceControlAction::Pull => Some("Pulling…"),
        SourceControlAction::Push { .. } => Some("Pushing…"),
        SourceControlAction::Sync => Some("Syncing…"),
        SourceControlAction::Continue { .. } => Some("Continuing…"),
        _ => None,
    }
}

fn action_name(kind: SourceControlActionKind) -> &'static str {
    use SourceControlActionKind as Kind;
    match kind {
        Kind::Stage => "Stage",
        Kind::Unstage => "Unstage",
        Kind::Discard => "Discard",
        Kind::Commit => "Commit",
        Kind::UndoCommit => "Undo commit",
        Kind::Fetch => "Fetch",
        Kind::Pull => "Pull",
        Kind::Push => "Push",
        Kind::Sync => "Sync",
        Kind::Stash => "Stash",
        Kind::StashApply => "Apply stash",
        Kind::StashPop => "Pop stash",
        Kind::StashDrop => "Drop stash",
        Kind::Continue => "Continue",
        Kind::Abort => "Abort",
    }
}

/// `Push failed`, said above what git answered.
pub fn action_failure(action: &SourceControlAction) -> String {
    format!("{} failed", action_name(action.kind()))
}

/// What a network action did, said once it is done; local ones show for themselves.
pub fn action_success(action: &SourceControlAction, branch: Option<&str>) -> Option<String> {
    let on = match branch.filter(|branch| !branch.is_empty()) {
        Some(branch) => format!(" {branch}"),
        None => String::new(),
    };
    match action {
        SourceControlAction::Fetch => Some("Fetched.".into()),
        SourceControlAction::Pull => Some(format!("Pulled{on}.")),
        SourceControlAction::Push { remote } => Some(
            match remote.as_deref().filter(|remote| !remote.is_empty()) {
                Some(remote) => format!("Published{on} to {remote}."),
                None => format!("Pushed{on}."),
            },
        ),
        SourceControlAction::Sync => Some(format!("Synced{on}.")),
        SourceControlAction::Commit { push: true, .. } => {
            Some(format!("Committed and pushed{on}."))
        }
        _ => None,
    }
}

/// The rest of a line after `prefix`, whatever the case of its letters.
fn after_prefix<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let head = line.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &line[prefix.len()..])
}

fn after_reason_mark(line: &str) -> Option<&str> {
    after_prefix(line, "fatal:").or_else(|| after_prefix(line, "error:"))
}

/// The line of git's answer that says what went wrong: its first `error:` or `fatal:`, else
/// its first line that is not a hint.
pub fn git_output_summary(output: &str) -> String {
    let lines: Vec<&str> = output
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty())
        .collect();
    let reason = lines
        .iter()
        .find(|line| after_reason_mark(line).is_some())
        .or_else(|| {
            lines
                .iter()
                .find(|line| after_prefix(line, "hint:").is_none())
        })
        .copied()
        .unwrap_or("");
    match after_reason_mark(reason) {
        Some(rest) => js_trim_start(rest).to_owned(),
        None => reason.to_owned(),
    }
}

/// What finishes or abandons the operation under way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OperationActions {
    pub continue_label: Option<&'static str>,
    pub abort: &'static str,
}

pub fn operation_actions(operation: GitOperation) -> OperationActions {
    let (continue_label, abort) = match operation {
        GitOperation::Merge => (None, "Abort merge"),
        GitOperation::Rebase => (Some("Continue"), "Abort rebase"),
        GitOperation::CherryPick | GitOperation::Revert => (Some("Continue"), "Abort"),
        GitOperation::Bisect => (None, "Reset"),
    };
    OperationActions {
        continue_label,
        abort,
    }
}
