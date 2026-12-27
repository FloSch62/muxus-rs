//! Source control as `docs/assets/screenshots/source-control.png` frames it: the panel of a
//! session on web-01 in the sidebar's sheet, and beside it a changed file's two versions in
//! the session's editor. Nothing is read: the repository and the file are the reference
//! capture's. Nothing touches the real home directory.
//!
//! ```text
//! hack/shot.sh --size 1420x570 out.png -- target/debug/examples/scenes source_control
//! ```
//!
//! `MUXUS_SCENE`: `panel` (default, the reference), `inline` (the comparison as one column),
//! `states` (a merge under way with a conflict, a failed push, stashes and commits, one of
//! them open), `clean` (nothing changed: the one button that syncs), `off` (a host source
//! control is turned off for), `empty` (no session to follow), `pane` (the view as a tool
//! pane has it, without its own header). Other texts in the comparison: `folds` (two
//! changes far apart, what lies between them folded away), `long` (lines longer than the
//! view), `scrolled` (the same scrolled sideways, with a selection), `mixed` (lines only
//! one side has), `find` (the find bar open over the changed text), `find-case` (the same with Match
//! Case on), `goto` (Go to Line open over it), `read-only` (the message beside its cursor
//! that the text cannot be edited), `review` (the Accessible Diff Viewer over the texts),
//! `hunks` (changes with lines put in between them, lines taken out, and
//! a line that differs in the whitespace at its end only); `folds-inline`, `mixed-inline`
//! and `hunks-inline` show them as one column.
//! `MUXUS_THEME=dark` for the dark variant.

use muxus_app::features::source_control::diff_view::{GitDiffTab, git_diff_tab};
use muxus_app::features::source_control::hub::{HubInput, SourceControlHub};
use muxus_app::features::source_control::model::{DiffTab, ScopeTab, diff_tab_path, working_diff};
use muxus_app::features::source_control::panel::{
    SourceControlPanel, TITLE, source_control_pane, source_control_panel,
};
use muxus_app::model::ssh_profile;
use muxus_app::state::tabs::TabStatus;
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitCommitSummary, GitFileChange, GitHead, GitOperation,
    GitRemote, GitRepository, GitStash, SourceControlAction, SourceControlCommitResponse,
    SourceControlFileResponse, SourceControlStatusResponse, SourceControlTarget,
};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, layout};

use crate::support::scene;

const ROOT: &str = "/home/deploy/edge";
const CONNECTION: &str = "demo";
/// The moment the commits' ages are told from.
const NOW_MS: i64 = 1_796_800_000_000;

const ORIGINAL: &str = "services:
  edge:
    image: ghcr.io/acme/edge:2.8.1
    restart: unless-stopped
    ports:
      - \"80:8080\"
    environment:
      LOG_LEVEL: info
      UPSTREAM: http://cache-01:6379
    healthcheck:
      test: curl -fsS localhost:8080/healthz
      interval: 10s
";

const MODIFIED: &str = "services:
  edge:
    image: ghcr.io/acme/edge:2.14.1
    restart: unless-stopped
    ports:
      - \"80:8080\"
    environment:
      LOG_LEVEL: info
      UPSTREAM: http://cache-01:6379
    healthcheck:
      test: curl -fsS localhost:8080/healthz
      interval: 5s
      retries: 3
";

fn change(
    path: &str,
    area: GitChangeArea,
    kind: GitChangeKind,
    lines: Option<(u32, u32)>,
) -> GitFileChange {
    let mut change = GitFileChange::new(path, area, kind);
    if let Some((additions, deletions)) = lines {
        change.additions = Some(additions);
        change.deletions = Some(deletions);
    }
    change
}

fn compose() -> GitFileChange {
    change(
        "docker-compose.yml",
        GitChangeArea::Unstaged,
        GitChangeKind::Modified,
        Some((3, 2)),
    )
}

fn commit(
    hash: &str,
    subject: &str,
    author: &str,
    ago_seconds: i64,
    refs: &[&str],
) -> GitCommitSummary {
    GitCommitSummary {
        hash: hash.repeat(5),
        short_hash: hash[..7].to_owned(),
        time: NOW_MS / 1000 - ago_seconds,
        author: author.to_owned(),
        refs: refs.iter().map(|name| (*name).to_owned()).collect(),
        subject: subject.to_owned(),
    }
}

/// The repository of the reference capture.
fn edge() -> GitRepository {
    GitRepository {
        root: ROOT.into(),
        folders: vec!["/home/deploy".into()],
        head: GitHead {
            branch: Some("rollout".into()),
            oid: Some("4f9d2c1a".repeat(5)),
            upstream: Some("origin/rollout".into()),
            ahead: Some(1),
            behind: Some(0),
        },
        changes: vec![
            change(
                "deploy.sh",
                GitChangeArea::Staged,
                GitChangeKind::Modified,
                Some((4, 1)),
            ),
            compose(),
            change(
                "README.md",
                GitChangeArea::Unstaged,
                GitChangeKind::Modified,
                Some((2, 0)),
            ),
        ],
        remotes: vec![GitRemote {
            name: "origin".into(),
            url: "https://git.example.net/ops/edge.git".into(),
        }],
        ..GitRepository::default()
    }
}

/// A repository with everything the view can say of one.
fn busy_edge() -> GitRepository {
    let mut renamed = change(
        "docs/rollout.md",
        GitChangeArea::Staged,
        GitChangeKind::Renamed,
        Some((1, 1)),
    );
    renamed.orig_path = Some("docs/release.md".into());
    let mut conflict = change(
        "config/limits.yml",
        GitChangeArea::Conflict,
        GitChangeKind::Conflict,
        None,
    );
    conflict.conflict = Some("both modified".into());
    let mut binary = change(
        "assets/logo.png",
        GitChangeArea::Unstaged,
        GitChangeKind::Modified,
        None,
    );
    binary.binary = true;
    GitRepository {
        operation: Some(GitOperation::Merge),
        changes: vec![
            conflict,
            renamed,
            change(
                "deploy.sh",
                GitChangeArea::Staged,
                GitChangeKind::Modified,
                Some((4, 1)),
            ),
            compose(),
            binary,
            change(
                "scripts/old-rollout.sh",
                GitChangeArea::Unstaged,
                GitChangeKind::Deleted,
                Some((0, 38)),
            ),
            change(
                "notes/",
                GitChangeArea::Untracked,
                GitChangeKind::Untracked,
                None,
            ),
        ],
        truncated: true,
        stashes: vec![GitStash {
            reference: "stash@{0}".into(),
            hash: "9a31c0de".repeat(5),
            time: NOW_MS / 1000 - 3 * 3600,
            message: "WIP on rollout: health checks".into(),
        }],
        commits: vec![
            commit(
                "4f9d2c1a",
                "Roll the edge image forward",
                "Dana Reyes",
                25 * 60,
                &["HEAD -> rollout"],
            ),
            commit(
                "b7e2a904",
                "Check the upstream before a restart",
                "Dana Reyes",
                26 * 3600,
                &["origin/rollout", "tag: v2.8.1"],
            ),
            commit(
                "13c5f6aa",
                "Keep the cache address in one place",
                "Lee Park",
                9 * 86_400,
                &[],
            ),
        ],
        ..edge()
    }
}

fn clean_edge() -> GitRepository {
    GitRepository {
        changes: Vec::new(),
        commits: vec![commit(
            "4f9d2c1a",
            "Roll the edge image forward",
            "Dana Reyes",
            25 * 60,
            &["HEAD -> rollout"],
        )],
        ..edge()
    }
}

fn session() -> ScopeTab {
    ScopeTab {
        id: "web-01".into(),
        profile: Some(ssh_profile("web-01")),
        conn_id: Some(CONNECTION.into()),
        status: TabStatus::Connected,
        terminal_cwd: Some("/home/deploy".into()),
        browsed: None,
        label: "web-01".into(),
    }
}

/// The window as the reference has it: the top bar and the rail of the canvas, the view on
/// the sidebar's sheet, and the session's pane with the comparison in its editor.
struct Scene {
    panel: Entity<SourceControlPanel>,
    diff: Option<Entity<GitDiffTab>>,
    /// The view fills the pane instead of the sidebar.
    pane: bool,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let sheet = |content: muxus_ui::gpui_kit::Div| {
            content
                .bg(p.sidebar_sheet)
                .border_1()
                .border_color(p.sidebar_edge)
                .overflow_hidden()
        };
        // The rail's room, then the sheets, as the reference's window lays them out.
        let canvas = div()
            .flex()
            .flex_1()
            .min_h_0()
            .pt(px(6.))
            .pr(px(6.))
            .child(div().w(px(47.)).flex_none());
        // The sidebar draws the title row of its panels; a pane's heading is not drawn here.
        let header = (!self.pane).then(|| {
            let actions = self.panel.update(cx, |panel, cx| panel.header_actions(cx));
            actions.into_iter().fold(
                muxus_ui::widgets::PanelHeader::new("SourceControl", TITLE),
                |header, action| header.action(action),
            )
        });
        let content = if self.pane {
            canvas.child(sheet(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .rounded_t(px(10.))
                    .child(self.panel.clone()),
            ))
        } else {
            canvas
                .child(sheet(
                    div()
                        .flex()
                        .flex_col()
                        .w(px(444.))
                        .flex_none()
                        .rounded_tr(px(10.))
                        .children(header)
                        .child(self.panel.clone()),
                ))
                .child(div().w(px(6.)).flex_none())
                // The pane's tabs stand above its sheet, and the editor's own above what
                // it shows.
                .child(sheet(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .mt(px(layout::TAB_STRIP_HEIGHT))
                        .rounded_tl(px(10.))
                        .child(
                            div()
                                .h(px(layout::TAB_STRIP_HEIGHT - 2.))
                                .flex_none()
                                .border_b_1()
                                .border_color(p.sidebar_edge),
                        )
                        .children(self.diff.clone()),
                ))
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.sidebar)
            .child(div().h(px(layout::TOP_BAR_HEIGHT)).flex_none())
            .child(content)
    }
}

pub fn main() {
    let which = scene::scene("panel");
    let scratch = tempfile::tempdir().unwrap();
    let (backend, _runtime) = scene::demo_backend(scratch.path());
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let (backend, which) = (backend.clone(), which.clone());
            scene::open(cx, move |window, cx| {
                let hub = cx.new(|_| {
                    let mut hub = SourceControlHub::new(backend.clone());
                    hub.freeze();
                    hub
                });
                let remote = which != "off";
                hub.update(cx, |hub, cx| {
                    hub.set_catalog(Vec::new(), Vec::new(), cx);
                    hub.sync(
                        HubInput {
                            tabs: if which == "empty" {
                                Vec::new()
                            } else {
                                vec![session()]
                            },
                            active_tab: Some("web-01".into()),
                            enabled: true,
                            remote,
                            refresh_seconds: 0.,
                            off_hosts: Vec::new(),
                            windows: false,
                            focused: true,
                        },
                        cx,
                    );
                });
                let pane = which == "pane";
                let panel = if pane {
                    source_control_pane(hub.clone(), "web-01", cx)
                } else {
                    source_control_panel(hub.clone(), cx)
                };
                panel.update(cx, |panel, cx| {
                    panel.freeze_clock(NOW_MS);
                    panel.set_shown(true, cx);
                });
                let repository = match which.as_str() {
                    "states" => busy_edge(),
                    "clean" => clean_edge(),
                    _ => edge(),
                };
                hub.update(cx, |hub, cx| {
                    let view = hub.scope_view(hub.followed());
                    let Some(scope) = view.scope else {
                        return;
                    };
                    hub.show_reading(
                        &scope,
                        SourceControlStatusResponse::Ok {
                            git_version: Some("2.43.0".into()),
                            repositories: vec![repository.clone()],
                            problems: Vec::new(),
                        },
                        cx,
                    );
                    if which == "states" {
                        let key = format!("{}|{ROOT}", scope.key);
                        hub.set_message(&key, "Merge the health checks", cx);
                        hub.show_failure(
                            &key,
                            &SourceControlAction::Push { remote: None },
                            "To https://git.example.net/ops/edge.git\n ! [rejected]        rollout -> rollout (fetch first)\nerror: failed to push some refs to 'https://git.example.net/ops/edge.git'",
                            cx,
                        );
                        let head = &repository.commits[0];
                        for fold in ["stashes", "commits"] {
                            hub.toggle_fold(&format!("{key}|{fold}"), cx);
                        }
                        hub.toggle_fold(&format!("{key}|commits|{}|entry", head.hash), cx);
                        hub.show_commit(
                            &scope.key,
                            ROOT,
                            SourceControlCommitResponse {
                                hash: head.hash.clone(),
                                message: "Roll the edge image forward\n\nThe health check of 2.8 waited too long for a host that was\nalready gone. 2.14 asks every five seconds and gives up after three."
                                    .into(),
                                author: head.author.clone(),
                                time: head.time,
                                parent: Some(repository.commits[1].hash.clone()),
                                files: vec![
                                    change(
                                        "docker-compose.yml",
                                        GitChangeArea::Staged,
                                        GitChangeKind::Modified,
                                        Some((3, 2)),
                                    ),
                                    change(
                                        "healthz/probe.sh",
                                        GitChangeArea::Staged,
                                        GitChangeKind::Added,
                                        Some((21, 0)),
                                    ),
                                ],
                                truncated: false,
                            },
                            cx,
                        );
                    }
                });
                let diff = (!pane && !matches!(which.as_str(), "empty" | "off")).then(|| {
                    let path = diff_tab_path(&DiffTab {
                        target: SourceControlTarget::ssh(CONNECTION),
                        root: ROOT.into(),
                        request: working_diff(&compose()),
                    });
                    let tab = git_diff_tab(&path, backend.clone(), cx)
                        .expect("the path names a comparison");
                    let (original, modified) = match which.trim_end_matches("-inline") {
                        "folds" => (
                            include_str!("texts/folds.before.txt"),
                            include_str!("texts/folds.after.txt"),
                        ),
                        "long" | "scrolled" => (
                            include_str!("texts/long.before.txt"),
                            include_str!("texts/long.after.txt"),
                        ),
                        "mixed" => (
                            include_str!("texts/mixed.before.txt"),
                            include_str!("texts/mixed.after.txt"),
                        ),
                        "hunks" => (
                            include_str!("texts/hunks.before.txt"),
                            include_str!("texts/hunks.after.txt"),
                        ),
                        _ => (ORIGINAL, MODIFIED),
                    };
                    tab.update(cx, |tab, cx| {
                        tab.set_inline(which.ends_with("inline"), cx);
                        tab.show(
                            SourceControlFileResponse::Ok {
                                text: original.into(),
                            },
                            SourceControlFileResponse::Ok {
                                text: modified.into(),
                            },
                            cx,
                        );
                    });
                    if matches!(which.as_str(), "find" | "find-case" | "goto" | "read-only" | "review") {
                        // What lies over the changed text, once the editors are there.
                        let (tab, which) = (tab.downgrade(), which.clone());
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(400))
                                .await;
                            cx.update(|cx| {
                                let view = tab.upgrade().and_then(|tab| tab.read(cx).view().cloned());
                                let window = cx.windows().into_iter().next();
                                if let (Some(view), Some(window)) = (view, window) {
                                    let _ = window.update(cx, |_, window, cx| {
                                        view.update(cx, |diff, cx| {
                                            diff.focus(window, cx);
                                            match which.as_str() {
                                                "goto" => diff.open_goto_line(1, window, cx),
                                                "read-only" => diff.say_read_only(1, cx),
                                                "review" => diff.review_step(true, window, cx),
                                                _ => diff.open_find(window, cx),
                                            }
                                            if which == "find-case" {
                                                diff.toggle_find_switch(1, false, cx);
                                            }
                                        });
                                    });
                                }
                            });
                        })
                        .detach();
                    }
                    if which == "scrolled" {
                        // From the third letter of the second line to the eighth of the
                        // fourth, 150px to the right: once the editors are there.
                        let offset = |line: usize, column: usize| {
                            modified
                                .split_inclusive('\n')
                                .take(line - 1)
                                .map(str::len)
                                .sum::<usize>()
                                + column
                                - 1
                        };
                        let selection = offset(2, 3)..offset(4, 8);
                        let tab = tab.downgrade();
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(400))
                                .await;
                            cx.update(|cx| {
                                let editors = tab
                                    .upgrade()
                                    .and_then(|tab| tab.read(cx).view())
                                    .and_then(|view| view.read(cx).editors());
                                if let Some((_, changed)) = editors {
                                    changed.update(cx, |state, cx| {
                                        state.set_selected_range(selection, cx);
                                        state.set_scroll_offset(
                                            muxus_ui::gpui_kit::point(px(-150.), px(0.)),
                                            cx,
                                        );
                                    });
                                }
                            });
                        })
                        .detach();
                    }
                    // The tab in front has the keyboard, which goes to the changed file's editor.
                    let focus = muxus_ui::gpui_kit::Focusable::focus_handle(tab.read(cx), cx);
                    window.focus(&focus, cx);
                    tab
                });
                cx.new(|_| Scene { panel, diff, pane }).into()
            });
        });
}
