//! Source control, as VS Code shows it, for the folders open in this window's sessions
//! (`client/src/components/SourceControlPanel.tsx`): each repository with its branch, its
//! changes by area, its stashes and its latest commits. A file opens as a comparison of its
//! two versions. Changes are staged, discarded and committed here, and the branch pushed and
//! pulled, as in an editor.
//!
//! One view serves both places it shows in: the sidebar's panel, which follows the window's
//! session, and a tool pane, which is one session's.

use std::collections::{HashMap, HashSet};

use muxus_core::source_control::{GitRepository, SourceControlStatusResponse};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::{InputEditorStyle, InputEvent, TextareaState};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, ClipboardItem, Context, ElementId, Entity, Focusable, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, weight};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::{AnchorBounds, IconButton, Placement, Tooltip, bounds_probe};

use super::activity::repository_key;
use super::hub::{PanelTab, Reading, ScopeView, SourceControlHub, StatusKey};
use super::menus::{
    Command, CommitOptions, MenuEntry, NO_FOLDER, NO_SESSION, NoticeAction, STASH_MESSAGE_LABEL,
    abort_question, commit_action, commit_needs_message, commit_placeholder, discard_plan,
    drop_stash_question, no_git, no_repository, off_notice, session_menu, stash_action,
    stash_question,
};
use super::model::{SourceControlScope, now_ms};
use super::repository::{CommitField, RepositoryParts, repository_section, shows_commit_box};
use super::rows::{NoticeIcon, NoticeSpec, RowContext, notice};
use crate::features::launcher::kit::show_toast;
use crate::features::management::logic::editor::HOTKEY_MOD_LABEL;
use crate::features::sftp::dialogs::{ConfirmOptions, DialogQueue, PromptOptions};

/// What the view is called, on its header and on the rail.
pub const TITLE: &str = "Source control";

/// Where a view shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelPlacement {
    /// The sidebar's panel, which draws the title row every panel opens with ([`TITLE`],
    /// [`SourceControlPanel::header_actions`]).
    Sidebar,
    /// A tool pane: the pane's heading names it and takes its buttons
    /// ([`SourceControlPanel::header_actions`]).
    Pane,
}

struct OpenMenu {
    position: Point<Pixels>,
    entries: Vec<MenuEntry>,
}

struct MessageInput {
    state: Entity<TextareaState>,
    /// What the field writes in while it is empty, as it was last told.
    placeholder: String,
    _subscription: Subscription,
}

/// What a frame of the view shows.
struct Snapshot {
    view: ScopeView,
    /// Git is read on SSH hosts.
    remote: bool,
    data: Option<SourceControlStatusResponse>,
    /// Nothing was read yet and a reading is under way.
    loading: bool,
    error: Option<String>,
    fetching: bool,
}

pub struct SourceControlPanel {
    hub: Entity<SourceControlHub>,
    tab: PanelTab,
    placement: PanelPlacement,
    /// The buttons stand in a pane's heading, where they are smaller than in a title row.
    actions_in_heading: bool,
    shown: bool,
    /// The session and the folders of the list last shown: a `cd` keeps it on screen until
    /// the new one is read; another session never shows the one before's.
    last: Option<(String, StatusKey)>,
    menu: Option<OpenMenu>,
    /// The row under the pointer.
    hovered: Option<SharedString>,
    /// The commit boxes' fields, by repository.
    inputs: HashMap<String, MessageInput>,
    /// The repositories a commit was asked of without a message; typing clears it.
    asked: HashSet<String>,
    dialogs: DialogQueue,
    scroll: ScrollHandle,
    /// A fixed "now" for the ages of commits, in a scene or a test.
    clock: Option<i64>,
    _subscriptions: Vec<Subscription>,
}

impl SourceControlPanel {
    pub fn new(
        hub: Entity<SourceControlHub>,
        tab: PanelTab,
        placement: PanelPlacement,
        cx: &mut Context<Self>,
    ) -> Self {
        let id = cx.entity_id();
        let viewer_tab = tab.clone();
        hub.update(cx, |hub, cx| hub.set_viewer(id, viewer_tab, false, cx));
        let released = hub.downgrade();
        let subscriptions = vec![
            cx.observe(&hub, |_, _, cx| cx.notify()),
            cx.on_release(move |_, cx| {
                let _ = released.update(cx, |hub, cx| hub.remove_viewer(id, cx));
            }),
        ];
        Self {
            hub,
            tab,
            placement,
            // A pane's buttons go to its heading unless the pane is told it has none.
            actions_in_heading: placement == PanelPlacement::Pane,
            shown: false,
            last: None,
            menu: None,
            hovered: None,
            inputs: HashMap::new(),
            asked: HashSet::new(),
            dialogs: DialogQueue::new(),
            scroll: ScrollHandle::new(),
            clock: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn hub(&self) -> &Entity<SourceControlHub> {
        &self.hub
    }

    /// The view is on screen, or behind something: git is read for it only while it shows.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        let (id, tab) = (cx.entity_id(), self.tab.clone());
        self.hub
            .update(cx, |hub, cx| hub.set_viewer(id, tab, shown, cx));
        cx.notify();
    }

    /// Where the view shows.
    pub fn placement(&self) -> PanelPlacement {
        self.placement
    }

    /// Where the place that holds a pane's view shows [`Self::header_actions`]: in the
    /// pane's heading, or, for a pane without one, in a title row above the view
    /// (`PanelActionsSlotContext`). The heading's buttons are smaller.
    pub fn set_actions_in_heading(&mut self, in_heading: bool, cx: &mut Context<Self>) {
        if self.actions_in_heading != in_heading {
            self.actions_in_heading = in_heading;
            cx.notify();
        }
    }

    /// The ages of commits are told from this moment instead of the clock's.
    pub fn freeze_clock(&mut self, now_ms: i64) {
        self.clock = Some(now_ms);
    }

    /// The session shown, as the hub reads it now.
    fn scope_view(&self, cx: &App) -> ScopeView {
        let hub = self.hub.read(cx);
        hub.scope_view(hub.tab_of(&self.tab).as_deref())
    }

    fn snapshot(&mut self, cx: &App) -> Snapshot {
        let hub = self.hub.read(cx);
        let view = hub.scope_view(hub.tab_of(&self.tab).as_deref());
        let remote = hub.input().remote;
        let mut snapshot = Snapshot {
            view,
            remote,
            data: None,
            loading: false,
            error: None,
            fetching: false,
        };
        let Some(scope) = &snapshot.view.scope else {
            return snapshot;
        };
        let reading = hub.reading(scope);
        let own = reading.and_then(|reading| reading.data.as_ref());
        snapshot.fetching = snapshot.view.readable && reading.is_some_and(Reading::fetching);
        snapshot.error = reading.and_then(|reading| reading.error.clone());
        match own {
            Some(data) => {
                snapshot.data = Some(data.clone());
                self.last = Some((scope.tab_id.clone(), StatusKey::of(scope)));
            }
            None => {
                snapshot.data = self
                    .last
                    .as_ref()
                    .filter(|(tab, _)| *tab == scope.tab_id)
                    .and_then(|(_, key)| hub.reading_of(key))
                    .and_then(|reading| reading.data.clone());
                snapshot.loading =
                    snapshot.data.is_none() && reading.is_some_and(Reading::fetching);
            }
        }
        snapshot
    }

    /// The repository at `root` in what the view shows.
    fn repository(
        &self,
        scope: &SourceControlScope,
        root: &str,
        cx: &App,
    ) -> Option<GitRepository> {
        let hub = self.hub.read(cx);
        let own = hub.reading(scope).and_then(|reading| reading.data.as_ref());
        let shown = own.or_else(|| {
            self.last
                .as_ref()
                .filter(|(tab, _)| *tab == scope.tab_id)
                .and_then(|(_, key)| hub.reading_of(key))
                .and_then(|reading| reading.data.as_ref())
        })?;
        shown
            .repositories()
            .iter()
            .find(|repo| repo.root == root)
            .cloned()
    }

    fn open_menu(
        &mut self,
        position: Point<Pixels>,
        entries: Vec<MenuEntry>,
        cx: &mut Context<Self>,
    ) {
        if entries.is_empty() {
            return;
        }
        self.menu = Some(OpenMenu { position, entries });
        cx.notify();
    }

    fn set_hovered(&mut self, id: SharedString, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered {
            Some(id)
        } else if self.hovered.as_ref() == Some(&id) {
            None
        } else {
            return;
        };
        if self.hovered != next {
            self.hovered = next;
            cx.notify();
        }
    }

    /// Runs an action on a repository of the session shown.
    fn act(
        &self,
        scope: &SourceControlScope,
        repo: &GitRepository,
        action: muxus_core::source_control::SourceControlAction,
        cx: &mut Context<Self>,
    ) {
        let branch = repo.head.branch.clone();
        self.hub
            .update(cx, |hub, cx| {
                hub.run_action(scope, &repo.root, branch.as_deref(), action, cx)
            })
            .detach();
    }

    /// What a click asked for.
    pub fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.scope_view(cx);
        let Some(scope) = view.scope else {
            return;
        };
        match command {
            Command::Act { root, action } => {
                if let Some(repo) = self.repository(&scope, &root, cx) {
                    self.act(&scope, &repo, action, cx);
                }
            }
            Command::Discard { root, changes } => {
                let Some(repo) = self.repository(&scope, &root, cx) else {
                    return;
                };
                let Some(plan) = discard_plan(&repo, &changes) else {
                    return;
                };
                let answer = self.dialogs.confirm(
                    ConfirmOptions {
                        title: plan.question.title,
                        description: Some(plan.question.description),
                        confirm_label: plan.question.confirm_label.to_owned(),
                        destructive: plan.destructive,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                let action = plan.action;
                cx.spawn(async move |this, cx| {
                    if answer.await.confirmed {
                        let _ = this.update(cx, |this, cx| this.act(&scope, &repo, action, cx));
                    }
                })
                .detach();
            }
            Command::Commit { root, options } => self.commit(&scope, &root, options, window, cx),
            Command::Stash { root, untracked } => {
                let Some(repo) = self.repository(&scope, &root, cx) else {
                    return;
                };
                let question = stash_question(untracked);
                let answer = self.dialogs.prompt(
                    PromptOptions {
                        title: question.title,
                        description: Some(question.description),
                        label: STASH_MESSAGE_LABEL.to_owned(),
                        allow_empty: true,
                        confirm_label: question.confirm_label,
                        ..Default::default()
                    },
                    |this: &mut Self| &mut this.dialogs,
                    window,
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if let Some(message) = answer.await {
                        let _ = this.update(cx, |this, cx| {
                            this.act(&scope, &repo, stash_action(untracked, &message), cx)
                        });
                    }
                })
                .detach();
            }
            Command::DropStash { root, stash } => {
                let Some(repo) = self.repository(&scope, &root, cx) else {
                    return;
                };
                let question = drop_stash_question(&stash);
                let answer = self.dialogs.confirm(
                    ConfirmOptions {
                        title: question.title,
                        description: Some(question.description),
                        confirm_label: question.confirm_label,
                        destructive: true,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await.confirmed {
                        let action = muxus_core::source_control::SourceControlAction::StashDrop {
                            stash: muxus_core::source_control::GitStashRef {
                                reference: stash.reference.clone(),
                                hash: stash.hash.clone(),
                            },
                        };
                        let _ = this.update(cx, |this, cx| this.act(&scope, &repo, action, cx));
                    }
                })
                .detach();
            }
            Command::Abort { root, operation } => {
                let Some(repo) = self.repository(&scope, &root, cx) else {
                    return;
                };
                let action = muxus_core::source_control::SourceControlAction::Abort { operation };
                let Some(question) = abort_question(operation) else {
                    self.act(&scope, &repo, action, cx);
                    return;
                };
                let answer = self.dialogs.confirm(
                    ConfirmOptions {
                        title: question.title,
                        description: Some(question.description),
                        confirm_label: question.confirm_label,
                        destructive: true,
                        ..Default::default()
                    },
                    window,
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    if answer.await.confirmed {
                        let _ = this.update(cx, |this, cx| this.act(&scope, &repo, action, cx));
                    }
                })
                .detach();
            }
            Command::OpenDiff {
                root,
                request,
                keep,
            } => self.hub.update(cx, |hub, cx| {
                hub.open_diff(&scope, &root, request, keep, cx);
            }),
            Command::OpenFile { root, path } => self.hub.update(cx, |hub, cx| {
                hub.open_file(&scope, &root, &path, cx);
            }),
            Command::Copy { text, what } => copy(text, &what, cx),
            Command::CopyMessage { root, hash, title } => {
                let message = self
                    .hub
                    .read(cx)
                    .commit(&scope.key, &root, &hash)
                    .and_then(|details| details.data.as_ref())
                    .map_or(title, |data| data.message.clone());
                copy(message, "message", cx);
            }
            Command::TurnOffHost => self.hub.update(cx, |hub, cx| hub.turn_off_host(&scope, cx)),
            Command::TurnOnHost => self.hub.update(cx, |hub, cx| hub.turn_on_host(&scope, cx)),
            Command::Refresh => {
                if view.readable {
                    self.hub.update(cx, |hub, cx| hub.refresh(&scope, cx));
                }
            }
            Command::Dismiss { key } => self.hub.update(cx, |hub, cx| hub.dismiss(&key, cx)),
            Command::Fold { key } => self.hub.update(cx, |hub, cx| hub.toggle_fold(&key, cx)),
            Command::FoldEntry { key, root, hash } => self.hub.update(cx, |hub, cx| {
                hub.toggle_fold(&key, cx);
                if hub.is_open(&key) {
                    hub.read_commit(&scope, &root, &hash, cx);
                }
            }),
        }
    }

    /// `commit` of the box and of the repository: a commit asked for without a message asks
    /// for one; a message typed on while the commit ran is the next commit's.
    fn commit(
        &mut self,
        scope: &SourceControlScope,
        root: &str,
        options: CommitOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.repository(scope, root, cx) else {
            return;
        };
        let key = repository_key(&scope.key, root);
        let (busy, message) = {
            let activity = self.hub.read(cx).activity();
            (activity.busy(&key), activity.message(&key).to_owned())
        };
        if busy {
            return;
        }
        if commit_needs_message(&repo, &message, options) {
            self.asked.insert(key.clone());
            if let Some(input) = self.inputs.get(&key) {
                input.state.update(cx, |state, cx| state.focus(window, cx));
            }
            cx.notify();
            return;
        }
        let action = commit_action(&repo, &message, options);
        let branch = repo.head.branch.clone();
        let done = self.hub.update(cx, |hub, cx| {
            hub.run_action(scope, root, branch.as_deref(), action, cx)
        });
        let hub = self.hub.downgrade();
        cx.spawn(async move |_, cx| {
            if done.await {
                let _ = hub.update(cx, |hub, cx| {
                    if hub.activity().message(&key) == message {
                        hub.set_message(&key, "", cx);
                    }
                });
            }
        })
        .detach();
    }

    /// The field of a repository's commit box, with what it holds and says while empty.
    fn message_field(
        &mut self,
        key: &str,
        message: &str,
        placeholder: String,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommitField {
        if !self.inputs.contains_key(key) {
            let state = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 10));
            let owner = key.to_owned();
            let subscription = cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.asked.remove(&owner);
                    this.hub
                        .update(cx, |hub, cx| hub.set_message(&owner, value, cx));
                    cx.notify();
                }
            });
            self.inputs.insert(
                key.to_owned(),
                MessageInput {
                    state,
                    placeholder: String::new(),
                    _subscription: subscription,
                },
            );
        }
        let state = self.inputs[key].state.clone();
        let new_placeholder = self
            .inputs
            .get_mut(key)
            .filter(|input| input.placeholder != placeholder)
            .map(|input| {
                input.placeholder = placeholder.clone();
                placeholder
            });
        let text = theme.palette.text.primary;
        let style = InputEditorStyle {
            foreground: text,
            muted_foreground: alpha(text, if theme.mode.is_dark() { 0.5 } else { 0.42 }),
            background: Hsla::transparent_black(),
            border: Hsla::transparent_black(),
            selection: theme.components.text_selection,
            caret: text,
            ..Default::default()
        };
        let focused = state.update(cx, |state, cx| {
            state.set_editor_style(style);
            // The message lives outside the view: a commit clears it, another view writes it.
            if state.value().as_ref() != message {
                state.set_value(message.to_owned(), window, cx);
            }
            if let Some(placeholder) = new_placeholder {
                state.set_placeholder(placeholder, window, cx);
            }
            state.focus_handle(cx).is_focused(window)
        });
        CommitField { state, focused }
    }

    fn row_context(&self, theme: Theme, cx: &mut Context<Self>) -> RowContext {
        let (run, open, hover) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );
        RowContext {
            theme,
            run: std::rc::Rc::new(move |command, window, cx| {
                let _ = run.update(cx, |this, cx| this.run(command, window, cx));
            }),
            menu: std::rc::Rc::new(move |position, entries, _, cx| {
                let _ = open.update(cx, |this, cx| this.open_menu(position, entries, cx));
            }),
            hover: std::rc::Rc::new(move |id, hovered, _, cx| {
                let _ = hover.update(cx, |this, cx| this.set_hovered(id, hovered, cx));
            }),
            hovered: self.hovered.clone(),
        }
    }

    /// The buttons of the view's header: "Refresh", a spinner while git is read. A tool
    /// pane's heading mounts them; the sidebar's panel has them at the end of its title row.
    pub fn header_actions(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = *cx.theme();
        let (readable, fetching) = {
            let hub = self.hub.read(cx);
            let view = hub.scope_view(hub.tab_of(&self.tab).as_deref());
            let fetching =
                view.readable && view.scope.as_ref().is_some_and(|scope| hub.fetching(scope));
            (view.readable, fetching)
        };
        vec![self.refresh_button(readable, fetching, &theme, cx)]
    }

    fn refresh_button(
        &self,
        readable: bool,
        fetching: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = ("source-control-refresh", cx.entity_id());
        // A title row's icons are 18 px and its spinner 16; a pane's heading has both at 15
        // (`PanelHeader`, `PaneHeading`). Either way the button has 5 px around its icon.
        let (glyph, spinner) = if self.actions_in_heading {
            (15., 15.)
        } else {
            (18., 16.)
        };
        if fetching {
            // The button's room, with the spinner where its icon is.
            let anchor = AnchorBounds::default();
            return div()
                .id(id)
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(glyph + 10.))
                .child(CircularProgress::new(
                    ("source-control-refreshing", cx.entity_id()),
                    spinner,
                    theme.palette.primary.main,
                ))
                .child(bounds_probe(&anchor))
                .tooltip(Tooltip::anchored("Refresh", anchor, Placement::Bottom))
                .on_click(cx.listener(|this, _, window, cx| this.run(Command::Refresh, window, cx)))
                .into_any_element();
        }
        IconButton::new(id, "Refresh")
            .icon_size(glyph)
            .padding(5.)
            .tooltip("Refresh")
            .disabled(!readable)
            .on_click(cx.listener(|this, _, window, cx| this.run(Command::Refresh, window, cx)))
            .into_any_element()
    }

    fn render_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.menu.as_ref()?;
        let entity = cx.entity().downgrade();
        let icons = open.entries.iter().any(|entry| entry.icon.is_some());
        let mut content = menu::paper(theme);
        for (index, entry) in open.entries.iter().enumerate() {
            if entry.divider && index > 0 {
                content = content.child(menu_divider(theme));
            }
            let mut item = MenuItem::new(
                ElementId::NamedInteger("source-control-menu".into(), index as u64),
                entry.label.clone(),
            )
            .disabled(entry.disabled);
            item = match entry.icon {
                Some(name) => item.icon(name),
                // Text lines up with the entries that have an icon.
                None if icons => item.leading(div()),
                None => item,
            };
            if entry.danger {
                item = item.destructive();
            }
            let (entity, command) = (entity.clone(), entry.command.clone());
            content = content.child(item.on_click(move |_, window, cx| {
                let command = command.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                    this.run(command, window, cx);
                });
            }));
        }
        let dismiss = entity;
        Some(
            menu::popup(
                open.position,
                move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    });
                },
                content,
            )
            .into_any_element(),
        )
    }

    /// `SessionHeader`: the session followed and where it is: the terminal's folder, and the
    /// file browser's when that is another one.
    fn render_session(
        &self,
        scope: &SourceControlScope,
        enabled: bool,
        ctx: &RowContext,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &ctx.theme;
        let p = theme.palette;
        let items = session_menu(scope, enabled);
        let (open, on_button) = (ctx.menu.clone(), items.clone());
        // A small icon button's own size (`pxToRem(18)`), which makes the row a little
        // taller than its 16px icon.
        let more = IconButton::new(
            ("source-control-session-actions", cx.entity_id()),
            "MoreVert",
        )
        .icon_size(theme.typography.px_to_rem(18.))
        .padding(2.)
        .tooltip("Session actions")
        .on_click(move |event, window, cx| {
            open(event.position(), on_button.clone(), window, cx);
        });
        let mut header = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(12.))
            .pt(px(4.))
            .pb(px(8.))
            // With the gap above the row that follows, the 4px under the line.
            .mb(px(3.))
            .border_b_1()
            .border_color(p.divider)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .child(div().flex().flex_none().child(icon(
                        if scope.local {
                            "LaptopOutlined"
                        } else {
                            "DnsOutlined"
                        },
                        16.,
                        p.text.secondary,
                    )))
                    .child(
                        div().flex_1().min_w_0().child(
                            label(scope.label.clone())
                                .variant(theme.typography.body2)
                                .weight(weight::SEMIBOLD)
                                .color(p.text.primary),
                        ),
                    )
                    .child(more),
            );
        let lines = [
            scope
                .cwd
                .as_ref()
                .map(|path| ("TerminalOutlined", path, "Terminal")),
            scope
                .browsed
                .as_ref()
                .map(|path| ("FolderOutlined", path, "File browser")),
        ];
        for (name, path, what) in lines.into_iter().flatten() {
            let anchor = AnchorBounds::default();
            header = header.child(
                div()
                    .id(ElementId::Name(
                        format!("source-control-session-{what}").into(),
                    ))
                    .relative()
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .mt(px(2.))
                    .child(div().flex().flex_none().pt(px(2.)).child(icon(
                        name,
                        14.,
                        p.text.secondary,
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(fonts::system_mono())
                            .text_size(px(theme.typography.caption.size))
                            .line_height(px(theme.typography.caption.line_height))
                            .text_color(p.text.secondary)
                            .child(SharedString::from(path.clone())),
                    )
                    .child(bounds_probe(&anchor))
                    .tooltip(Tooltip::anchored(
                        format!("{what}: {path}"),
                        anchor,
                        Placement::Right,
                    )),
            );
        }
        let open = ctx.menu.clone();
        header
            .on_mouse_down(
                MouseButton::Right,
                move |event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    open(event.position, items.clone(), window, cx);
                },
            )
            .into_any_element()
    }

    /// The rows of a session: what is said of it, then its repositories.
    fn render_scope(
        &self,
        scope: &SourceControlScope,
        snapshot: &Snapshot,
        fields: &HashMap<String, CommitField>,
        ctx: &RowContext,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = vec![self.render_session(scope, snapshot.view.enabled, ctx, cx)];
        if !snapshot.view.enabled {
            rows.push(notice(
                NoticeSpec::new(
                    "source-control-off",
                    NoticeIcon::Icon("VisibilityOffOutlined"),
                    off_notice(scope, snapshot.remote),
                )
                .actions(vec![NoticeAction::new("Turn on", Command::TurnOnHost)]),
                ctx,
            ));
            return rows;
        }
        if scope.folders.is_empty() {
            rows.push(notice(
                NoticeSpec::new(
                    "source-control-no-folder",
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    NO_FOLDER,
                ),
                ctx,
            ));
            return rows;
        }
        if let Some(error) = &snapshot.error {
            rows.push(notice(
                NoticeSpec::new(
                    "source-control-error",
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    format!("Could not read git: {error}"),
                )
                .tone(Status::Error)
                .actions(vec![NoticeAction::new("Retry", Command::Refresh)]),
                ctx,
            ));
        }
        match &snapshot.data {
            Some(SourceControlStatusResponse::NoGit) => rows.push(notice(
                NoticeSpec::new(
                    "source-control-no-git",
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    no_git(scope.local),
                ),
                ctx,
            )),
            Some(SourceControlStatusResponse::Unsupported { message }) => rows.push(notice(
                NoticeSpec::new(
                    "source-control-unsupported",
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    message.clone(),
                ),
                ctx,
            )),
            _ => {}
        }
        if snapshot.loading {
            rows.push(notice(
                NoticeSpec::new(
                    "source-control-reading",
                    NoticeIcon::Spinner,
                    "Reading git…",
                ),
                ctx,
            ));
        }
        let Some(SourceControlStatusResponse::Ok {
            repositories,
            problems,
            ..
        }) = &snapshot.data
        else {
            return rows;
        };
        {
            let parts = RepositoryParts {
                scope,
                hub: self.hub.read(cx),
                fields,
                asked: &self.asked,
                now_ms: self.clock.unwrap_or_else(now_ms),
            };
            for repo in repositories {
                rows.extend(repository_section(repo, 0, &parts, ctx));
            }
        }
        for (index, problem) in problems.iter().enumerate() {
            rows.push(notice(
                NoticeSpec::new(
                    format!("source-control-problem-{index}"),
                    NoticeIcon::Icon("ErrorOutlineOutlined"),
                    format!(
                        "{}: {}",
                        problem.folder,
                        problem.message.split('\n').next().unwrap_or_default()
                    ),
                )
                .tone(Status::Warning)
                .detail(problem.message.clone()),
                ctx,
            ));
        }
        if !snapshot.loading && snapshot.error.is_none() && repositories.is_empty() {
            rows.push(empty_state(no_repository(scope.folders.len()), &ctx.theme));
        }
        rows
    }
}

fn copy(text: String, what: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    show_toast(Status::Success, format!("Copied the {what}."), cx);
}

/// `EmptyState`: the view's mark, and why there is nothing under it.
fn empty_state(text: &'static str, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    div()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .gap(px(12.))
        .p(px(24.))
        .pt(px(32.))
        .child(icon("SourceControl", 32., p.text.disabled))
        .child(
            div().w_full().child(
                paragraph(text)
                    .variant(theme.typography.body2)
                    .color(p.text.secondary)
                    .center(),
            ),
        )
        .into_any_element()
}

impl Render for SourceControlPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let snapshot = self.snapshot(cx);
        // The commit boxes on screen get their fields before anything is drawn.
        let mut fields = HashMap::new();
        if let (Some(scope), Some(data), true) =
            (&snapshot.view.scope, &snapshot.data, snapshot.view.enabled)
        {
            let wanted: Vec<(String, String, String)> = {
                let hub = self.hub.read(cx);
                data.repositories()
                    .iter()
                    .filter(|repo| shows_commit_box(scope, repo, hub))
                    .map(|repo| {
                        let key = repository_key(&scope.key, &repo.root);
                        let message = hub.activity().message(&key).to_owned();
                        (key, message, commit_placeholder(repo, HOTKEY_MOD_LABEL))
                    })
                    .collect()
            };
            for (key, message, placeholder) in wanted {
                let field = self.message_field(&key, &message, placeholder, &theme, window, cx);
                fields.insert(key, field);
            }
        }
        let ctx = self.row_context(theme, cx);
        let rows = match &snapshot.view.scope {
            None => vec![empty_state(NO_SESSION, &theme)],
            Some(scope) => self.render_scope(scope, &snapshot, &fields, &ctx, cx),
        };
        let listed = snapshot.view.scope.is_some();
        let menu = self.render_menu(&theme, cx);
        let dialogs = self
            .dialogs
            .render(|this: &mut Self| &mut this.dialogs, window, cx);
        div()
            .id(("source-control-panel", cx.entity_id()))
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .font_family(fonts::UI)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("source-control-rows")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            // The list's own room above and under its rows.
                            .when_listed(listed)
                            .children(rows),
                    )
                    .child(muxus_ui::widgets::scrollbar::vertical(&self.scroll, &theme)),
            )
            .children(menu)
            .children(dialogs)
    }
}

/// `List sx={{ py: 0.5 }}`: the rows of a session have 4px above and under them; the words
/// of a view without a session have their own room.
trait ListPadding: Styled + Sized {
    fn when_listed(self, listed: bool) -> Self {
        if listed {
            self.pt(px(4.)).pb(px(5.))
        } else {
            self
        }
    }
}

impl<T: Styled> ListPadding for T {}

/// The sidebar's view: it follows the session the window's hub follows.
pub fn source_control_panel(
    hub: Entity<SourceControlHub>,
    cx: &mut App,
) -> Entity<SourceControlPanel> {
    cx.new(|cx| SourceControlPanel::new(hub, PanelTab::Followed, PanelPlacement::Sidebar, cx))
}

/// A tool pane's view: the source control of one session, by its tab.
pub fn source_control_pane(
    hub: Entity<SourceControlHub>,
    tab_id: impl Into<String>,
    cx: &mut App,
) -> Entity<SourceControlPanel> {
    cx.new(|cx| {
        SourceControlPanel::new(hub, PanelTab::Tab(tab_id.into()), PanelPlacement::Pane, cx)
    })
}
