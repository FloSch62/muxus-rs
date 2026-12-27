//! One repository in the view (`client/src/components/SourceControlRepository.tsx`): its
//! branch, what is under way, the commit box, its changes by area, its stashes and its latest
//! commits. A commit or a stash opens to the files it changed.

use std::collections::{HashMap, HashSet};

use muxus_core::source_control::{GitRepository, repository_name};
use muxus_ui::gpui_kit::base::input::TextareaState;
use muxus_ui::gpui_kit::{
    AnyElement, ElementId, Entity, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use muxus_ui::theme::Status;

use super::activity::repository_key;
use super::commit_box::{CommitBoxSpec, commit_box, sync_button};
use super::hub::SourceControlHub;
use super::menus::{
    Command, HistoryEntry, MenuEntry, branch_summary, change_actions, change_menu, commit_entry,
    commit_menu, failure_notice, group_actions, history_menu, message_body, operation_notice,
    repository_menu, repository_tooltip, stash_entry, stash_menu, windows_root,
};
use super::model::{
    SourceControlScope, brings_own_message, can_diff, change_groups, changed_file_count,
    commit_diff, commit_plan, line_totals, working_diff,
};
use super::rows::{
    ChangeSpec, FoldSpec, NoticeIcon, NoticeSpec, RowContext, caption, change_row, fold_row,
    notice, plain_row,
};

/// A commit box's field as the panel keeps it.
pub(super) struct CommitField {
    pub state: Entity<TextareaState>,
    pub focused: bool,
}

/// What the rows of a repository are drawn from.
pub(super) struct RepositoryParts<'a> {
    pub scope: &'a SourceControlScope,
    pub hub: &'a SourceControlHub,
    pub fields: &'a HashMap<String, CommitField>,
    /// The repositories a commit was asked of without a message.
    pub asked: &'a HashSet<String>,
    pub now_ms: i64,
}

/// The repositories whose commit box shows, with what each writes in while it is empty.
pub(super) fn shows_commit_box(
    scope: &SourceControlScope,
    repo: &GitRepository,
    hub: &SourceControlHub,
) -> bool {
    hub.is_open(&repository_key(&scope.key, &repo.root))
        && (!repo.changes.is_empty() || brings_own_message(repo.operation))
}

const TRUNCATED: &str = "More files changed than are listed.";

/// `RepositorySection`.
pub(super) fn repository_section(
    repo: &GitRepository,
    depth: usize,
    parts: &RepositoryParts<'_>,
    ctx: &RowContext,
) -> Vec<AnyElement> {
    let (scope, hub) = (parts.scope, parts.hub);
    let key = repository_key(&scope.key, &repo.root);
    let open = hub.is_open(&key);
    let activity = hub.activity();
    let busy = activity.busy(&key);
    let windows = windows_root(scope.local, &repo.root);
    let count = changed_file_count(&repo.changes);
    let mut rows = Vec::new();

    let mut head = FoldSpec::new(
        key.clone(),
        depth,
        open,
        Command::Fold { key: key.clone() },
        repository_name(&repo.root).to_owned(),
    );
    head.icon = Some("SourceControl");
    head.bold = true;
    head.secondary = Some(branch_summary(repo).into());
    head.tooltip = repository_tooltip(repo);
    head.menu = Some(repository_menu(repo, busy));
    head.totals = line_totals(&repo.changes);
    head.count = (count > 0).then_some(count);
    rows.push(fold_row(head, ctx));
    if !open {
        return rows;
    }

    if let Some((text, actions)) = operation_notice(repo) {
        rows.push(notice(
            NoticeSpec::new(
                format!("{key}|operation"),
                NoticeIcon::Icon("ErrorOutlineOutlined"),
                text,
            )
            .depth(depth + 1)
            .tone(Status::Warning)
            .actions(actions),
            ctx,
        ));
    }
    if !repo.changes.is_empty() || brings_own_message(repo.operation) {
        if let Some(field) = parts.fields.get(&key) {
            let message = activity.message(&key);
            rows.push(commit_box(
                CommitBoxSpec {
                    key: &key,
                    repo,
                    depth: depth + 1,
                    busy,
                    plan: commit_plan(&repo.changes, repo.operation, message),
                    input: field.state.clone(),
                    focused: field.focused,
                    asked: parts.asked.contains(&key) && message.trim().is_empty(),
                },
                ctx,
            ));
        }
    } else if let Some(button) = sync_button(&key, repo, depth + 1, busy, ctx) {
        rows.push(button);
    }
    if let Some(progress) = activity.progress(&key) {
        rows.push(notice(
            NoticeSpec::new(
                format!("{key}|progress"),
                NoticeIcon::Spinner,
                progress.to_owned(),
            )
            .depth(depth + 1),
            ctx,
        ));
    }
    if let Some(failure) = activity.failure(&key) {
        let (text, actions) = failure_notice(&key, failure);
        rows.push(notice(
            NoticeSpec::new(
                format!("{key}|failure"),
                NoticeIcon::Icon("ErrorOutlineOutlined"),
                text,
            )
            .depth(depth + 1)
            .tone(Status::Error)
            .detail(failure.output.clone())
            .actions(actions),
            ctx,
        ));
    }

    let groups = change_groups(&repo.changes);
    if groups.is_empty() {
        rows.push(notice(
            NoticeSpec::new(format!("{key}|clean"), NoticeIcon::Blank, "No changes")
                .depth(depth + 1),
            ctx,
        ));
    }
    for group in &groups {
        let group_key = format!("{key}|{}", group.id.as_str());
        let group_open = hub.is_open(&group_key);
        let mut row = FoldSpec::new(
            group_key.clone(),
            depth + 1,
            group_open,
            Command::Fold {
                key: group_key.clone(),
            },
            group.label,
        );
        row.count = Some(group.changes.len());
        row.actions = group_actions(repo, group);
        rows.push(fold_row(row, ctx));
        if !group_open {
            continue;
        }
        for change in &group.changes {
            let diffable = can_diff(change);
            rows.push(change_row(
                ChangeSpec {
                    id: format!("{key}|{}:{}", group.id.as_str(), change.path).into(),
                    change,
                    depth: depth + 2,
                    root: &repo.root,
                    windows,
                    open: diffable.then(|| working_diff(change)),
                    open_file: diffable
                        && change.kind != muxus_core::source_control::GitChangeKind::Deleted,
                    actions: change_actions(repo, change),
                    menu_items: change_menu(repo, change),
                },
                ctx,
            ));
        }
    }
    if repo.truncated {
        rows.push(notice(
            NoticeSpec::new(
                format!("{key}|truncated"),
                NoticeIcon::Icon("ErrorOutlineOutlined"),
                TRUNCATED,
            )
            .depth(depth + 2)
            .tone(Status::Warning),
            ctx,
        ));
    }
    if !repo.stashes.is_empty() {
        let entries = repo
            .stashes
            .iter()
            .map(|stash| stash_entry(stash, parts.now_ms))
            .collect();
        history_section(
            "Stashes",
            format!("{key}|stashes"),
            entries,
            repo,
            depth + 1,
            windows,
            |entry| stash_menu(repo, &entry.hash),
            parts,
            ctx,
            &mut rows,
        );
    }
    if !repo.commits.is_empty() {
        let entries = repo
            .commits
            .iter()
            .map(|commit| commit_entry(commit, parts.now_ms))
            .collect();
        history_section(
            "Commits",
            format!("{key}|commits"),
            entries,
            repo,
            depth + 1,
            windows,
            |entry| commit_menu(repo, &entry.hash, busy),
            parts,
            ctx,
            &mut rows,
        );
    }
    rows
}

/// `HistorySection` with its `HistoryRow`s.
#[allow(clippy::too_many_arguments)]
fn history_section(
    title: &'static str,
    fold_key: String,
    entries: Vec<HistoryEntry>,
    repo: &GitRepository,
    depth: usize,
    windows: bool,
    entry_menu: impl Fn(&HistoryEntry) -> Vec<MenuEntry>,
    parts: &RepositoryParts<'_>,
    ctx: &RowContext,
    rows: &mut Vec<AnyElement>,
) {
    let (scope, hub) = (parts.scope, parts.hub);
    let theme = &ctx.theme;
    let open = hub.is_open(&fold_key);
    let mut head = FoldSpec::new(
        fold_key.clone(),
        depth,
        open,
        Command::Fold {
            key: fold_key.clone(),
        },
        title,
    );
    head.count = Some(entries.len());
    rows.push(fold_row(head, ctx));
    if !open {
        return;
    }
    for entry in &entries {
        let entry_key = format!("{fold_key}|{}|entry", entry.hash);
        let entry_open = hub.is_open(&entry_key);
        let mut row = FoldSpec::new(
            entry_key.clone(),
            depth + 1,
            entry_open,
            Command::FoldEntry {
                key: entry_key.clone(),
                root: repo.root.clone(),
                hash: entry.hash.clone(),
            },
            entry.title.clone(),
        );
        row.ink = true;
        row.secondary = (!entry.refs.is_empty()).then(|| entry.refs.join(", ").into());
        row.tooltip = vec![entry.title.clone(), entry.meta.clone()];
        row.menu = Some(history_menu(&repo.root, entry, entry_menu(entry)));
        rows.push(fold_row(row, ctx));
        if !entry_open {
            continue;
        }
        // What a commit changed never changes, so it is read once, when first opened.
        let details = hub.commit(&scope.key, &repo.root, &entry.hash);
        let data = details.and_then(|details| details.data.as_ref());
        let mut about = plain_row(depth + 2, theme)
            .child(div().pl(px(20.)).child(caption(entry.meta.clone(), theme)));
        if let Some(body) = data.and_then(|data| message_body(&data.message)) {
            about = about.child(
                div()
                    .id(ElementId::Name(format!("{entry_key}|body").into()))
                    .pl(px(20.))
                    .max_h(px(120.))
                    .overflow_y_scroll()
                    .font_family(muxus_ui::theme::fonts::UI)
                    .text_size(px(theme.typography.caption.size))
                    .line_height(px(theme.typography.caption.line_height))
                    .text_color(theme.palette.text.secondary)
                    .child(SharedString::from(body)),
            );
        }
        rows.push(about.into_any_element());
        if details.is_none_or(|details| details.pending) {
            rows.push(notice(
                NoticeSpec::new(
                    format!("{entry_key}|reading"),
                    NoticeIcon::Spinner,
                    "Reading the commit…",
                )
                .depth(depth + 2),
                ctx,
            ));
        }
        if let Some(error) = details.and_then(|details| details.error.clone()) {
            rows.push(notice(
                NoticeSpec::new(
                    format!("{entry_key}|error"),
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    error,
                )
                .depth(depth + 2)
                .tone(Status::Error),
                ctx,
            ));
        }
        let Some(data) = data else {
            continue;
        };
        for file in &data.files {
            rows.push(change_row(
                ChangeSpec {
                    id: format!("{entry_key}|{}:{}", file.kind as u8, file.path).into(),
                    change: file,
                    depth: depth + 2,
                    root: &repo.root,
                    windows,
                    open: can_diff(file)
                        .then(|| commit_diff(file, &entry.hash, data.parent.as_deref())),
                    open_file: false,
                    actions: Vec::new(),
                    menu_items: Vec::new(),
                },
                ctx,
            ));
        }
        if data.truncated {
            rows.push(notice(
                NoticeSpec::new(
                    format!("{entry_key}|truncated"),
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    TRUNCATED,
                )
                .depth(depth + 2)
                .tone(Status::Warning),
                ctx,
            ));
        }
    }
}
