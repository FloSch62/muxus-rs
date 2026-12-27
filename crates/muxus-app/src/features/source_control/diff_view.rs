//! A changed file's two versions (`client/src/components/GitDiffView.tsx`).
//!
//! [`GitDiffTab`] is what an editor tab named by a `git-diff:` path shows: it reads the two
//! versions from the repository on the host it is on, says why one cannot be shown as text,
//! and puts a [`DiffView`] under the comparison's own heading. The comparison itself, two
//! code editors side by side or one with the lines taken out above the lines put in, is
//! `features::compare`'s and knows nothing of git.

use std::collections::HashMap;
use std::rc::Rc;

use muxus_core::api::SftpEntryType;
use muxus_core::source_control::{GitFileVersion, SourceControlFileResponse, SourceControlTarget};
use muxus_session::Backend;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, ParentElement, Render, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px,
};
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Status, fonts};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::toggle_button::{ToggleButtonGroup, toggle_options};
use muxus_ui::widgets::{Alert, AnchorBounds, IconButton, Placement, Tooltip, bounds_probe};

use super::hub::FileGenerations;
use super::model::{
    DiffRequest, DiffSide, DiffTab, diff_tab_file, is_diff_tab_path, parse_diff_tab_path,
    repository_file_path,
};
/// Two texts compared: read-only, with unchanged stretches folded away.
pub use crate::features::compare::diff_editor::DiffEditor as DiffView;
pub use crate::features::compare::diff_layout::{DiffMode, INLINE_BREAKPOINT, effective_mode};
use crate::features::sftp::editor::foreign::{
    ForeignTab, ForeignTabKind, ForeignTabLabel, ForeignTabRequest, register_foreign_tab_kind,
};
use crate::features::sftp::editor::workspace::EditorSource;
use crate::features::sftp::icons::file_type_icon;

// --- the tab -------------------------------------------------------------------------------

/// What a comparison's heading asks of the editor it is a tab of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitDiffEvent {
    /// "Open file": the changed file itself, by its path on the host.
    OpenFile { path: String },
    /// "Close comparison".
    Close,
}

/// The layout last picked in a comparison's heading, for each session's editor: its other
/// comparisons follow it (`inlineDiff` of the editor workspace).
#[derive(Clone, Default)]
struct DiffLayout {
    /// By the tab the editor belongs to; side by side where nothing was picked.
    inline: HashMap<String, bool>,
}

impl Global for DiffLayout {}

impl DiffLayout {
    fn of(editor: &str, cx: &App) -> bool {
        cx.try_global::<Self>()
            .and_then(|layout| layout.inline.get(editor))
            .copied()
            .unwrap_or(false)
    }
}

/// One side as read.
type SideReading = Result<SourceControlFileResponse, String>;

/// What a comparison's tab shows under its heading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitDiffState {
    /// A side is still read.
    Reading,
    /// A side could not be read: what the host answered.
    Failed(String),
    /// A side cannot be shown as text: why, for each such side.
    Unreadable(Vec<String>),
    /// The two versions, compared.
    Compared,
}

/// `sideProblem`: why a side cannot be shown as text.
pub fn side_problem(response: &SourceControlFileResponse, label: &str) -> Option<String> {
    match response {
        SourceControlFileResponse::Binary => Some(format!("{label} is a binary file.")),
        SourceControlFileResponse::TooLarge { bytes } => Some(format!(
            "{label} is {:.1} MiB, larger than can be compared.",
            *bytes as f64 / 1024. / 1024.
        )),
        _ => None,
    }
}

/// `sideText`.
fn side_text(response: &SourceControlFileResponse) -> &str {
    match response {
        SourceControlFileResponse::Ok { text } => text,
        _ => "",
    }
}

/// What the heading says is compared: the two versions by name.
pub fn diff_heading(tab: &DiffTab) -> String {
    let name = |side: &Option<DiffSide>, absent: &str| {
        side.as_ref()
            .map_or(absent.to_owned(), |side| side.label.clone())
    };
    format!(
        "{} ↔ {}",
        name(&tab.request.original, "Not there before"),
        name(&tab.request.modified, "Deleted")
    )
}

/// The changed file "Open file" opens: a comparison with the working tree has one.
pub fn diff_open_file(tab: &DiffTab, windows: bool) -> Option<String> {
    let modified = tab.request.modified.as_ref()?;
    matches!(modified.version, GitFileVersion::Worktree)
        .then(|| repository_file_path(&tab.root, &modified.path, tab.target.is_local() && windows))
}

/// A changed file's two versions in the session's editor, read from the repository on the
/// host it is on, read-only.
pub struct GitDiffTab {
    tab: DiffTab,
    backend: Backend,
    /// Original, then changed: what was last read of each.
    sides: [Option<SideReading>; 2],
    /// Which reading of the sides the answers under way belong to.
    reading: u64,
    /// The repository's files as they were when the sides were read.
    generation: u64,
    inline: bool,
    /// The tab whose editor the comparison is a tab of; empty outside an editor.
    editor: String,
    view: Option<Entity<DiffView>>,
    /// The keyboard is the comparison's while its tab is in front.
    focus: FocusHandle,
    _subscriptions: [Subscription; 2],
    /// Reads the sides again when the tab comes to the front.
    _front: Option<Subscription>,
}

impl EventEmitter<GitDiffEvent> for GitDiffTab {}

impl GitDiffTab {
    pub fn new(tab: DiffTab, backend: Backend, cx: &mut Context<Self>) -> Self {
        let generation = FileGenerations::of(&tab.target, &tab.root, cx);
        // An action on the repository changes its index and its working tree under the view.
        let subscription = cx.observe_global::<FileGenerations>(|this, cx| {
            let now = FileGenerations::of(&this.tab.target, &this.tab.root, cx);
            if now != this.generation {
                this.generation = now;
                this.refresh(cx);
            }
        });
        let layout = cx.observe_global::<DiffLayout>(|this, cx| {
            let inline = DiffLayout::of(&this.editor, cx);
            this.set_inline(inline, cx);
        });
        let mut this = Self {
            tab,
            backend,
            sides: [None, None],
            reading: 0,
            generation,
            inline: DiffLayout::of("", cx),
            editor: String::new(),
            view: None,
            focus: cx.focus_handle(),
            _subscriptions: [subscription, layout],
            _front: None,
        };
        this.read(true, cx);
        this
    }

    /// The comparison is a tab of the editor of the session `tab_id`: it is laid out as that
    /// editor's comparisons are.
    pub fn in_editor(mut self, tab_id: &str, cx: &App) -> Self {
        self.editor = tab_id.to_owned();
        self.inline = DiffLayout::of(&self.editor, cx);
        self
    }

    pub fn tab(&self) -> &DiffTab {
        &self.tab
    }

    /// The tab's name: the file compared.
    pub fn title(&self) -> &str {
        &self.tab.request.title
    }

    pub fn inline(&self) -> bool {
        self.inline
    }

    pub fn set_inline(&mut self, inline: bool, cx: &mut Context<Self>) {
        if self.inline == inline {
            return;
        }
        self.inline = inline;
        if let Some(view) = &self.view {
            let mode = mode_of(inline);
            view.update(cx, |view, cx| view.set_mode(mode, cx));
        }
        cx.notify();
    }

    /// Read the sides that change under the view again: the working tree and the index.
    /// What a commit holds never changes, so it is read once.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read(false, cx);
    }

    /// Read again whenever the keyboard comes to the comparison, which is when its tab comes
    /// to the front: the file may have been changed in the terminal meanwhile.
    pub fn refresh_when_in_front(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        self._front = Some(cx.on_focus_in(&focus, window, |this, _, cx| this.refresh(cx)));
    }

    fn side(&self, index: usize) -> Option<&DiffSide> {
        if index == 0 {
            self.tab.request.original.as_ref()
        } else {
            self.tab.request.modified.as_ref()
        }
    }

    fn read(&mut self, all: bool, cx: &mut Context<Self>) {
        self.reading += 1;
        let reading = self.reading;
        for index in 0..2 {
            let Some(side) = self.side(index).cloned() else {
                // Nothing on that side: a file added, or deleted.
                self.sides[index] = Some(Ok(SourceControlFileResponse::Missing));
                continue;
            };
            // A side that was read and cannot change is kept; one still awaited is asked
            // for again, since the answer under way belongs to the reading before.
            let read = matches!(self.sides[index], Some(Ok(_)));
            if !all && read && !side.version.changes_under_the_view() {
                continue;
            }
            let backend = self.backend.clone();
            let (target, root) = (self.tab.target.clone(), self.tab.root.clone());
            cx.spawn(async move |this, cx| {
                let result = backend
                    .source_control_file(target, root, side.path, side.version)
                    .await
                    .map_err(|error| error.message);
                let _ = this.update(cx, |this, cx| {
                    if this.reading == reading {
                        this.sides[index] = Some(result);
                        this.sides_changed(cx);
                    }
                });
            })
            .detach();
        }
        self.sides_changed(cx);
    }

    /// Both sides as text, once both were read and can be shown.
    fn texts(&self) -> Option<(&str, &str)> {
        match (&self.sides[0], &self.sides[1]) {
            (Some(Ok(original)), Some(Ok(modified))) if self.problems().is_empty() => {
                Some((side_text(original), side_text(modified)))
            }
            _ => None,
        }
    }

    fn sides_changed(&mut self, cx: &mut Context<Self>) {
        let texts = self
            .texts()
            .map(|(original, modified)| (original.to_owned(), modified.to_owned()));
        match (texts, &self.view) {
            (Some((original, modified)), Some(view)) => {
                view.update(cx, |view, cx| view.set_texts(original, modified, cx));
            }
            (Some((original, modified)), None) => {
                let mode = mode_of(self.inline);
                let file = diff_tab_file(&self.tab).to_owned();
                self.view = Some(
                    cx.new(|cx| DiffView::new(original, modified, mode, cx).colored_as(&file)),
                );
            }
            (None, _) => {}
        }
        cx.notify();
    }

    /// Show these two versions and read nothing: a scene's, or a test's.
    pub fn show(
        &mut self,
        original: SourceControlFileResponse,
        modified: SourceControlFileResponse,
        cx: &mut Context<Self>,
    ) {
        self.reading += 1;
        self.sides = [Some(Ok(original)), Some(Ok(modified))];
        let mode = mode_of(self.inline);
        self.view = self.texts().map(|(original, modified)| {
            let view =
                DiffView::computed(original, modified, mode).colored_as(diff_tab_file(&self.tab));
            cx.new(|_| view)
        });
        cx.notify();
    }

    fn loading(&self) -> bool {
        self.sides.iter().any(Option::is_none)
    }

    fn error(&self) -> Option<&str> {
        self.sides
            .iter()
            .find_map(|side| side.as_ref()?.as_ref().err())
            .map(String::as_str)
    }

    pub fn state(&self) -> GitDiffState {
        if self.loading() {
            return GitDiffState::Reading;
        }
        if let Some(error) = self.error() {
            return GitDiffState::Failed(error.to_owned());
        }
        let problems = self.problems();
        if problems.is_empty() {
            GitDiffState::Compared
        } else {
            GitDiffState::Unreadable(problems)
        }
    }

    /// The two versions compared, once both were read as text.
    pub fn view(&self) -> Option<&Entity<DiffView>> {
        self.view.as_ref()
    }

    /// Why a side cannot be shown as text.
    pub fn problems(&self) -> Vec<String> {
        let labels = [
            self.tab
                .request
                .original
                .as_ref()
                .map_or("The original", |side| side.label.as_str()),
            self.tab
                .request
                .modified
                .as_ref()
                .map_or("The changed file", |side| side.label.as_str()),
        ];
        self.sides
            .iter()
            .zip(labels)
            .filter_map(|(side, label)| side_problem(side.as_ref()?.as_ref().ok()?, label))
            .collect()
    }

    /// The comparison's heading (`RemoteEditorWorkspace.tsx`): the file's icon, the two
    /// versions by name, the layout, and the buttons that open the file and close the tab.
    pub fn render_heading(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let heading = diff_heading(&self.tab);
        let file = diff_tab_file(&self.tab);
        let name = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let anchor = AnchorBounds::default();
        let entity = cx.entity().downgrade();
        let toggle = ToggleButtonGroup::exclusive(
            "source-control-diff-layout",
            toggle_options(&["Side by side", "Inline"]),
            Some(usize::from(self.inline)),
            move |index, _, cx| {
                let _ = entity.update(cx, |this, cx| this.pick_layout(index == 1, cx));
            },
        )
        .inline(0., 8., 12.);
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .min_h(px(38.))
            .px(px(10.))
            .gap(px(4.))
            .border_b_1()
            .border_color(p.divider)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .child(file_type_icon(name, SftpEntryType::File)),
            )
            .child(
                div()
                    .id("source-control-diff-heading")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(
                        label(heading.clone())
                            .family(fonts::MONO)
                            .variant(theme.typography.caption)
                            .color(p.text.secondary),
                    )
                    .child(bounds_probe(&anchor))
                    .tooltip(Tooltip::anchored(heading, anchor, Placement::Bottom)),
            )
            .child(div().flex().flex_none().mr(px(4.)).child(toggle));
        if diff_open_file(&self.tab, cfg!(windows)).is_some() {
            row = row.child(
                IconButton::new("source-control-diff-open-file", "InsertDriveFileOutlined")
                    .tooltip("Open file")
                    .on_click(cx.listener(|this, _, _, cx| this.open_file(cx))),
            );
        }
        row.child(
            IconButton::new("source-control-diff-close", "Close")
                .tooltip("Close comparison")
                .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
        )
        .into_any_element()
    }

    /// "Open file": the changed file itself, in the editor the comparison is a tab of.
    pub fn open_file(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = diff_open_file(&self.tab, cfg!(windows)) {
            cx.emit(GitDiffEvent::OpenFile { path });
        }
    }

    /// "Close comparison".
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(GitDiffEvent::Close);
    }

    /// The layout picked in the heading: the editor's other comparisons take it, and the
    /// ones it opens after it.
    pub fn pick_layout(&mut self, inline: bool, cx: &mut Context<Self>) {
        self.set_inline(inline, cx);
        let mut layout = cx.try_global::<DiffLayout>().cloned().unwrap_or_default();
        layout.inline.insert(self.editor.clone(), inline);
        cx.set_global(layout);
    }
}

fn mode_of(inline: bool) -> DiffMode {
    if inline {
        DiffMode::Inline
    } else {
        DiffMode::SideBySide
    }
}

impl Render for GitDiffTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let heading = self.render_heading(cx);
        let state = self.state();
        let body = if state == GitDiffState::Reading {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .child(CircularProgress::new(
                    "source-control-diff-reading",
                    22.,
                    theme.palette.primary.main,
                ))
                .into_any_element()
        } else if state != GitDiffState::Compared {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(16.))
                .children(
                    self.error()
                        .map(|error| Alert::new(Status::Error, error.to_owned())),
                )
                .children(
                    self.problems()
                        .into_iter()
                        .map(|problem| Alert::new(Status::Info, problem)),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .children(self.view.clone())
                .into_any_element()
        };
        // The keyboard a tab is given goes on to the changed file's editor, as Monaco's
        // comparison takes it when its tab comes to the front.
        if self.focus.is_focused(window)
            && let Some(view) = self.view.clone()
        {
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.focus(window, cx));
            });
        }
        div()
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .min_h_0()
            .font_family(fonts::UI)
            .bg(theme.palette.background_paper)
            .child(heading)
            .child(body)
    }
}

impl Focusable for GitDiffTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The view of the comparison an editor path names, or `None` for any other path.
pub fn git_diff_tab(path: &str, backend: Backend, cx: &mut App) -> Option<Entity<GitDiffTab>> {
    let tab = parse_diff_tab_path(path)?;
    Some(cx.new(|cx| GitDiffTab::new(tab, backend, cx)))
}

// --- in the editor -------------------------------------------------------------------------

/// The editor's tabs that are comparisons: it mounts a [`GitDiffTab`] below its strip for
/// every path [`diff_tab_path`](super::model::diff_tab_path) wrote.
struct Comparisons {
    backend: Backend,
}

impl ForeignTabKind for Comparisons {
    fn claims(&self, path: &str, _: &EditorSource) -> bool {
        is_diff_tab_path(path) && parse_diff_tab_path(path).is_some()
    }

    fn label(&self, path: &str) -> Option<ForeignTabLabel> {
        let tab = parse_diff_tab_path(path)?;
        let file = diff_tab_file(&tab);
        Some(ForeignTabLabel {
            name: tab.request.title.clone(),
            tooltip: Some(diff_heading(&tab)),
            icon_name: file.rsplit(['/', '\\']).next().unwrap_or(file).to_owned(),
        })
    }

    fn open(&self, request: ForeignTabRequest, window: &mut Window, cx: &mut App) -> ForeignTab {
        // `claims` answered for this path, so it names a comparison; one that names nothing
        // after all compares nothing with nothing.
        let tab = parse_diff_tab_path(&request.path).unwrap_or_else(|| DiffTab {
            target: SourceControlTarget::Local,
            root: String::new(),
            request: DiffRequest {
                title: String::new(),
                original: None,
                modified: None,
            },
        });
        let backend = self.backend.clone();
        let view = cx.new(|cx| {
            let mut view = GitDiffTab::new(tab, backend, cx).in_editor(&request.tab_id, cx);
            view.refresh_when_in_front(window, cx);
            view
        });
        let host = request.host;
        window
            .subscribe(
                &view,
                cx,
                move |_, event: &GitDiffEvent, window, cx| match event {
                    GitDiffEvent::OpenFile { path } => host.open_file(path, cx),
                    GitDiffEvent::Close => host.close(window, cx),
                },
            )
            .detach();
        ForeignTab {
            focus: Some(view.read(cx).focus.clone()),
            view: view.into(),
        }
    }
}

/// Let the editors show comparisons: the one call the app makes, once, before a window opens
/// a `git-diff:` path.
pub fn register_diff_tabs(backend: Backend, cx: &mut App) {
    register_foreign_tab_kind(Rc::new(Comparisons { backend }), cx);
}

#[cfg(test)]
mod tests {
    use muxus_core::source_control::{
        GitChangeArea, GitChangeKind, GitFileChange, SourceControlTarget,
    };

    use super::*;
    use crate::features::source_control::model::{commit_diff, diff_tab_path, working_diff};

    const BEFORE: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.8.1\n    healthcheck:\n      interval: 10s\n";
    const AFTER: &str = "services:\n  edge:\n    image: ghcr.io/acme/edge:2.14.1\n    healthcheck:\n      interval: 5s\n      retries: 3\n";

    fn tab(change: &GitFileChange) -> DiffTab {
        DiffTab {
            target: SourceControlTarget::Local,
            root: "/srv/edge".into(),
            request: working_diff(change),
        }
    }

    fn change(area: GitChangeArea, kind: GitChangeKind) -> GitFileChange {
        GitFileChange::new("conf/docker-compose.yml", area, kind)
    }

    #[test]
    fn says_why_a_side_cannot_be_compared() {
        assert_eq!(
            side_problem(&SourceControlFileResponse::Binary, "logo.png · Index"),
            Some("logo.png · Index is a binary file.".to_owned())
        );
        assert_eq!(
            side_problem(
                &SourceControlFileResponse::TooLarge {
                    bytes: 9 * 1024 * 1024 + 512 * 1024
                },
                "The changed file"
            ),
            Some("The changed file is 9.5 MiB, larger than can be compared.".to_owned())
        );
        assert_eq!(side_problem(&SourceControlFileResponse::Missing, "x"), None);
        assert_eq!(
            side_problem(&SourceControlFileResponse::Ok { text: "a".into() }, "x"),
            None
        );
    }

    #[test]
    fn the_heading_names_both_versions() {
        let modified = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Modified));
        assert_eq!(
            diff_heading(&modified),
            "conf/docker-compose.yml · Index ↔ conf/docker-compose.yml · Working tree"
        );
        let added = tab(&change(GitChangeArea::Untracked, GitChangeKind::Untracked));
        assert_eq!(
            diff_heading(&added),
            "Not there before ↔ conf/docker-compose.yml · Working tree"
        );
        let deleted = tab(&change(GitChangeArea::Staged, GitChangeKind::Deleted));
        assert_eq!(
            diff_heading(&deleted),
            "conf/docker-compose.yml · HEAD ↔ Deleted"
        );
    }

    #[test]
    fn only_a_comparison_with_the_working_tree_opens_its_file() {
        let modified = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Modified));
        assert_eq!(
            diff_open_file(&modified, false),
            Some("/srv/edge/conf/docker-compose.yml".to_owned())
        );
        // What is staged, what a commit holds and what was deleted are not files to open.
        let staged = tab(&change(GitChangeArea::Staged, GitChangeKind::Modified));
        assert_eq!(diff_open_file(&staged, false), None);
        let deleted = tab(&change(GitChangeArea::Unstaged, GitChangeKind::Deleted));
        assert_eq!(diff_open_file(&deleted, false), None);
        let committed = DiffTab {
            request: commit_diff(
                &change(GitChangeArea::Staged, GitChangeKind::Modified),
                &"a".repeat(40),
                Some(&"b".repeat(40)),
            ),
            ..modified
        };
        assert_eq!(diff_open_file(&committed, false), None);
    }

    #[gpui::test]
    fn compares_two_texts_off_the_windows_thread(cx: &mut gpui::TestAppContext) {
        let view = cx.new(|cx| DiffView::new(BEFORE, AFTER, DiffMode::SideBySide, cx));
        // Nothing to lay out until the rows are worked out.
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_count(DiffMode::Inline), None)
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.row_count(DiffMode::SideBySide), Some(7));
            assert_eq!(view.row_count(DiffMode::Inline), Some(9));
            assert_eq!(view.mode(), DiffMode::SideBySide);
        });
        view.update(cx, |view, cx| {
            view.set_mode(DiffMode::Inline, cx);
            // The same texts again leave what is shown as it is.
            view.set_texts(BEFORE, AFTER, cx);
            assert_eq!(view.row_count(DiffMode::Inline), Some(9));
            view.set_texts(AFTER, AFTER, cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.mode(), DiffMode::Inline);
            assert_eq!(view.row_count(DiffMode::Inline), Some(7));
        });
    }

    #[gpui::test]
    fn folds_what_did_not_change_until_it_is_asked_for(cx: &mut gpui::TestAppContext) {
        let before: String = (1..=40).map(|n| format!("line {n}\n")).collect();
        let after = before.replace("line 20\n", "line twenty\n");
        let view = cx.new(|_| DiffView::computed(&before, &after, DiffMode::SideBySide));
        view.update(cx, |view, cx| {
            // Three lines stay around the change; the stretches before and after are one
            // row each.
            assert_eq!(
                view.row_count(DiffMode::SideBySide),
                Some(1 + 3 + 1 + 3 + 1)
            );
            view.unfold_all(cx);
            assert_eq!(view.row_count(DiffMode::SideBySide), Some(41));
            assert_eq!(view.row_count(DiffMode::Inline), Some(42));
        });
    }

    #[test]
    fn only_a_comparisons_path_names_a_tab() {
        let path = diff_tab_path(&tab(&change(
            GitChangeArea::Unstaged,
            GitChangeKind::Modified,
        )));
        assert!(is_diff_tab_path(&path));
        assert_eq!(
            parse_diff_tab_path(&path),
            Some(tab(&change(
                GitChangeArea::Unstaged,
                GitChangeKind::Modified
            )))
        );
        assert!(!is_diff_tab_path("/srv/edge/conf/docker-compose.yml"));
    }
}
