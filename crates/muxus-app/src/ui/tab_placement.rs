//! Where the menus put a tab, beyond what the model of the tabs does alone
//! (`components/TabPlacement.tsx`): beside the pane its tab view has in focus, and its split
//! saved as a workspace of its own, with the question that asks for the name.

use muxus_app::features::workspaces::layout::split_snapshot;
use muxus_app::features::workspaces::list::next_workspace_name;
use muxus_app::state::tab_canvas::tab_view_of;
use muxus_app::state::tab_menu::{
    SAVE_SPLIT_CONFIRM, SAVE_SPLIT_LABEL, SAVE_SPLIT_NOTE, SAVE_SPLIT_TITLE, SplitToSave,
    TabMenuAction, save_split_item, split_name_problem, split_saved_message, split_to_save,
};
use muxus_app::state::workspace_layout::PaneDirection;
use muxus_core::js::js_trim;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Styled, Subscription, Window, div, px,
};
use muxus_ui::label::paragraph;
use muxus_ui::theme::{ActiveTheme, Status, Theme};
use muxus_ui::widgets::typography::text;
use muxus_ui::widgets::{Button, Dialog, DialogWidth, MenuItem, TextField};

use crate::ui::group_controls::layout_diagram;
use crate::ui::shell::AppShell;

/// The question's place among the window's dialogs.
const SAVE_SPLIT_DIALOG: &str = "save-split";
/// How wide the split is drawn in the question (`LayoutDiagram`'s own width).
const DIAGRAM_WIDTH: f32 = 48.;

/// How the question about a split ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveSplitAnswer {
    /// Save the split of this tab under this name.
    Save {
        tab_id: String,
        name: String,
    },
    Cancelled,
}

/// The question before a split is saved as a workspace (`saveSplit` through `promptForText`):
/// the split in miniature beside what its panes are called, and the name to save it under.
pub struct SaveSplitDialog {
    tab_id: String,
    split: SplitToSave,
    /// The names the workspaces have: a new one takes none of them.
    taken: Vec<String>,
    pub(crate) input: Entity<InputState>,
    focus: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<SaveSplitAnswer> for SaveSplitDialog {}

impl Focusable for SaveSplitDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SaveSplitDialog {
    pub fn new(
        tab_id: String,
        split: SplitToSave,
        taken: Vec<String>,
        suggested: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(suggested, window, cx);
            state
        });
        let subscription =
            cx.subscribe(
                &input,
                |this: &mut Self, _, event: &InputEvent, cx| match event {
                    InputEvent::PressEnter { .. } => this.submit(cx),
                    _ => cx.notify(),
                },
            );
        // The suggested name is there to be typed over.
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        Self {
            tab_id,
            split,
            taken,
            input,
            focus: cx.focus_handle(),
            _subscription: subscription,
        }
    }

    fn name(&self, cx: &App) -> String {
        js_trim(&self.input.read(cx).value()).to_owned()
    }

    pub(crate) fn problem(&self, cx: &App) -> Option<&'static str> {
        split_name_problem(&self.name(cx), self.taken.iter().map(String::as_str))
    }

    pub(crate) fn can_submit(&self, cx: &App) -> bool {
        !self.name(cx).is_empty() && self.problem(cx).is_none()
    }

    pub(crate) fn submit(&mut self, cx: &mut Context<Self>) {
        if self.can_submit(cx) {
            cx.emit(SaveSplitAnswer::Save {
                tab_id: self.tab_id.clone(),
                name: self.name(cx),
            });
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            cx.emit(SaveSplitAnswer::Cancelled);
        }
    }
}

impl Render for SaveSplitDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let (body2, caption) = (theme.typography.body2, theme.typography.caption);
        let entity = cx.entity().downgrade();
        let (cancel, commit, close) = (entity.clone(), entity.clone(), entity);
        let words = |content: &str, color| {
            paragraph(content.to_owned())
                .size(body2.size)
                .line_height(body2.line_height)
                .color(color)
        };
        // `<Stack spacing={1}>`: the split and its panes, then what saving it means.
        let description = div()
            .flex()
            .flex_col()
            .gap(Theme::spacing(1.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(Theme::spacing(1.5))
                    .child(layout_diagram(
                        &self.split.layout,
                        &self.tab_id,
                        DIAGRAM_WIDTH,
                        p.text.primary,
                        None,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(words(&self.split.titles, p.text.primary)),
                    ),
            )
            .child(words(SAVE_SPLIT_NOTE, p.text.secondary));
        let field = TextField::new("save-split-name", &self.input)
            .label(SAVE_SPLIT_LABEL)
            .full_width();
        // `helperText={problem ?? ' '}`: the line under the field is there with nothing to say.
        let mut helper = div().mt(px(3.)).mx(px(14.)).h(px(caption.line_height));
        if let Some(problem) = self.problem(cx) {
            helper = helper.child(text(problem, caption, p.error.main));
        }
        let dialog = Dialog::new()
            .title(SAVE_SPLIT_TITLE)
            .max_width(DialogWidth::Xs)
            .full_width()
            .on_close(move |_, cx| {
                let _ = close.update(cx, |_, cx| cx.emit(SaveSplitAnswer::Cancelled));
            })
            .content(description)
            .content(div().mt(Theme::spacing(2.)).child(field))
            .content(helper)
            .action(
                Button::new("save-split-cancel", "Cancel").on_click(move |_, _, cx| {
                    let _ = cancel.update(cx, |_, cx| cx.emit(SaveSplitAnswer::Cancelled));
                }),
            )
            .action(
                Button::new("save-split-commit", SAVE_SPLIT_CONFIRM)
                    .contained()
                    .disabled(!self.can_submit(cx))
                    .on_click(move |_, _, cx| {
                        let _ = commit.update(cx, |this, cx| this.submit(cx));
                    }),
            );
        div()
            .id("save-split-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(dialog)
    }
}

impl AppShell {
    /// `showBesideFocus`: a tab comes into view beside the pane its own tab view has in focus.
    pub(crate) fn place_beside_focus(&mut self, tab_id: &str, direction: PaneDirection) {
        let front = tab_view_of(&self.tabs, tab_id).map(|view| view.front.clone());
        let pane = front
            .and_then(|id| self.tabs.tab(&id).map(|tab| tab.pane_id.clone()))
            .unwrap_or_else(|| self.tabs.active_pane_id.clone());
        self.tabs.place_tab_beside(tab_id, &pane, direction);
    }

    /// Whether a split can be saved as a workspace now: the workspaces are loaded, and none
    /// is being saved (`saveSplitAction`).
    pub(crate) fn can_save_split(&self, cx: &App) -> bool {
        self.workspaces.as_ref().is_some_and(|workspaces| {
            let state = workspaces.read(cx).state();
            state.ready && !state.busy
        })
    }

    /// `saveSplitAction`: the row **Save split as workspace…** for the split of a tab, as the
    /// menus of the strip's buttons list it too.
    pub(crate) fn save_split_menu_item(&self, tab_id: &str, cx: &mut Context<Self>) -> MenuItem {
        let item = save_split_item(self.can_save_split(cx));
        let id = tab_id.to_owned();
        MenuItem::new("save-split", item.label)
            .icon(item.icon)
            .disabled(item.disabled)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run_tab_menu_action(&id, TabMenuAction::SaveSplit, window, cx);
            }))
    }

    /// `saveSplit`: ask what the workspace is to be called, then save the split of the tab
    /// under that name.
    pub(crate) fn ask_save_split(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let (taken, suggested) = {
            let state = workspaces.read(cx).state();
            (
                state
                    .workspaces
                    .iter()
                    .map(|workspace| workspace.name.clone())
                    .collect(),
                next_workspace_name(&state.workspaces),
            )
        };
        self.show_save_split(tab_id, taken, suggested, window, cx);
    }

    /// The question itself, given the names the workspaces have and the one to suggest.
    /// Nothing is asked for a tab that is in no split.
    fn show_save_split(
        &mut self,
        tab_id: &str,
        taken: Vec<String>,
        suggested: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(split) = split_to_save(&self.tabs, tab_id) else {
            return;
        };
        let tab_id = tab_id.to_owned();
        let dialog = cx.new(|cx| SaveSplitDialog::new(tab_id, split, taken, suggested, window, cx));
        self.mount_overlay(
            SAVE_SPLIT_DIALOG,
            dialog,
            window,
            cx,
            |this, _, answer: &SaveSplitAnswer, window, cx| {
                this.close_overlay(SAVE_SPLIT_DIALOG, window, cx);
                if let SaveSplitAnswer::Save { tab_id, name } = answer {
                    this.save_split(tab_id, name, cx);
                }
            },
        );
    }

    /// `saveSplitAsWorkspace`: the split as it is now goes to the workspaces, and the window
    /// says that it is saved, or why it is not.
    fn save_split(&mut self, tab_id: &str, name: &str, cx: &mut Context<Self>) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let split = split_snapshot(&self.tabs, self.multi_exec.read(cx).state(), tab_id);
        let split = match split {
            Ok(split) => split,
            Err(gone) => return self.show_toast(Status::Error, gone, cx),
        };
        let saving = workspaces.update(cx, |workspaces, cx| {
            workspaces.save_split_as(name, split, cx)
        });
        cx.spawn(async move |this, cx| {
            let saved = saving.await;
            let _ = this.update(cx, |this, cx| match saved {
                Ok(saved) => this.show_toast(Status::Success, split_saved_message(&saved.name), cx),
                Err(error) => this.show_toast(Status::Error, error, cx),
            });
        })
        .detach();
    }
}

/// `MUXUS_SCENE=save-split`: the question about the split of the tab in focus, as it opens in
/// a window whose one workspace is saved. A scene has no workspaces of its own to read.
pub(crate) fn scene_save_split(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let (Some(tab_id), Some(window)) = (shell.tabs.active_id.clone(), cx.active_window()) else {
        return;
    };
    let this = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = window.update(cx, |_, window, cx| {
            let _ = this.update(cx, |shell, cx| {
                let taken = vec![shell.workspace_name.clone()];
                shell.show_save_split(&tab_id, taken, "Workspace 2".to_owned(), window, cx);
            });
        });
    });
}
