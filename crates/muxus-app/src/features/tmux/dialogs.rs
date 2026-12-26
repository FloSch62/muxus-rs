//! The questions asked before something changes in a host's tmux: **New tmux session…**,
//! **Rename…** and **End session…** (the tmux half of `client/src/rex-actions.ts`, drawn
//! as `client/src/components/DialogHost.tsx` draws a prompt and a compact confirmation).
//!
//! A row or a menu makes a [`TmuxDialog`] for its [`TmuxQuestion`], draws it over the
//! window and acts on the [`TmuxAnswer`] it emits. The question before a session ends can
//! be turned off from the question itself: whoever asks leaves it out while the
//! `confirmRexEnd` preference is off, and turns the preference off when the answer says so.

use std::rc::Rc;

use muxus_core::tmux::TmuxSession;
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Styled, Window, div, px,
};
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::dialog::{CloseHandler, dialog_paper};
use muxus_ui::widgets::layer::modal_layer;
use muxus_ui::widgets::{Button, ButtonColor, Checkbox};

use super::records::ListedHost;
use crate::features::sftp::dialogs::{DialogQueue, PromptOptions};

/// What tmux takes for a name: one line without `#`, which it would read as the start of a
/// format. It writes a `.` or `:` in a session's name as `_` (`tmuxNameProblem`).
pub fn tmux_name_problem(name: &str) -> Option<String> {
    name.contains('#')
        .then(|| "tmux reads # as the start of a format: leave it out.".to_string())
}

fn name_check() -> Option<crate::features::sftp::dialogs::Validator> {
    Some(Rc::new(tmux_name_problem))
}

/// **New tmux session…**: a name for a session with one shell (`askNewRexSession`).
pub fn new_session_prompt(host: &ListedHost) -> PromptOptions {
    PromptOptions {
        title: "New tmux session".into(),
        description: Some(format!(
            "A shell {} that keeps running when the tab closes or the connection drops.",
            host.whereabouts()
        )),
        label: "Name".into(),
        placeholder: Some("Leave empty and tmux picks one".into()),
        allow_empty: true,
        confirm_label: "Start".into(),
        validate: name_check(),
        ..PromptOptions::default()
    }
}

/// **Rename…** of a session (`askRenameRexSession`).
pub fn rename_session_prompt(session: &TmuxSession) -> PromptOptions {
    PromptOptions {
        title: format!("Rename {}", session.label),
        label: "Name".into(),
        initial_value: session.label.clone(),
        confirm_label: "Rename".into(),
        validate: name_check(),
        ..PromptOptions::default()
    }
}

/// The words of **End session…** (`askEndRexSession` through `confirmEndingOnServer`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndQuestion {
    pub title: String,
    pub description: String,
    pub confirm_label: &'static str,
    pub checkbox: &'static str,
}

pub fn end_session_question(session: &TmuxSession) -> EndQuestion {
    let count = session.terminals().count();
    let (closes, it) = if count == 1 {
        ("Its terminal closes".to_string(), "it")
    } else {
        (format!("Its {count} terminals close"), "them")
    };
    EndQuestion {
        title: format!("End {}?", session.label),
        description: format!(
            "{closes} and the programs in {it} are ended, on the server and for every client. The tabs that show {it} close."
        ),
        confirm_label: "End session",
        checkbox: "Don’t ask again",
    }
}

/// What is asked.
#[derive(Clone, Debug, PartialEq)]
pub enum TmuxQuestion {
    NewSession { host: ListedHost },
    RenameSession { session: TmuxSession },
    EndSession { session: TmuxSession },
}

/// How a question ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TmuxAnswer {
    /// Start a session; without a name tmux picks one (`actions::new_session`).
    NewSession { name: Option<String> },
    /// Rename the session to this (`actions::rename_session`).
    RenameSession { name: String },
    /// End the session (`actions::end_session`), and close its tabs when it has ended
    /// (`plan::ended_tabs`). `dont_ask_again`: turn the `confirmRexEnd` preference off.
    EndSession { dont_ask_again: bool },
    /// Dismissed, or a new name that is the one the session has: nothing to do.
    Dismissed,
}

/// What a typed name asks for (the lines after `promptForText` in `rex-actions.ts`).
pub fn prompt_answer(question: &TmuxQuestion, typed: Option<String>) -> TmuxAnswer {
    let Some(typed) = typed else {
        return TmuxAnswer::Dismissed;
    };
    let name = typed.trim();
    match question {
        TmuxQuestion::NewSession { .. } => TmuxAnswer::NewSession {
            name: (!name.is_empty()).then(|| name.to_string()),
        },
        TmuxQuestion::RenameSession { session } if !name.is_empty() && name != session.label => {
            TmuxAnswer::RenameSession {
                name: name.to_string(),
            }
        }
        _ => TmuxAnswer::Dismissed,
    }
}

/// One of the three questions, over the whole window.
pub struct TmuxDialog {
    question: TmuxQuestion,
    prompts: DialogQueue,
    /// **Don’t ask again** of the question before a session ends.
    checked: bool,
    focus: FocusHandle,
}

impl EventEmitter<TmuxAnswer> for TmuxDialog {}

impl Focusable for TmuxDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TmuxDialog {
    pub fn new(question: TmuxQuestion, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let mut prompts = DialogQueue::new();
        let options = match &question {
            TmuxQuestion::NewSession { host } => Some(new_session_prompt(host)),
            TmuxQuestion::RenameSession { session } => Some(rename_session_prompt(session)),
            TmuxQuestion::EndSession { .. } => None,
        };
        match options {
            Some(options) => {
                let typed =
                    prompts.prompt(options, |this: &mut Self| &mut this.prompts, window, cx);
                let asked = question.clone();
                cx.spawn(async move |this, cx| {
                    let answer = prompt_answer(&asked, typed.await);
                    let _ = this.update(cx, |_, cx| cx.emit(answer));
                })
                .detach();
            }
            // A confirmation is often reached from the keyboard, so the keyboard has to be
            // able to finish it: Enter commits, Escape keeps things as they are.
            None => window.focus(&focus, cx),
        }
        Self {
            question,
            prompts,
            checked: false,
            focus,
        }
    }

    pub fn question(&self) -> &TmuxQuestion {
        &self.question
    }

    fn end(&mut self, confirmed: bool, cx: &mut Context<Self>) {
        cx.emit(if confirmed {
            TmuxAnswer::EndSession {
                dont_ask_again: self.checked,
            }
        } else {
            TmuxAnswer::Dismissed
        });
    }

    /// The compact confirmation (`ConfirmBody` with `compact`): a 360px paper with 20px
    /// around a 17px title, the consequence, and one row of the box to tick and the buttons.
    fn render_end(
        &mut self,
        asked: EndQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let h6 = theme.typography.h6;
        // `'& button': { minHeight: 32 }` on a small button's 22.75px line.
        let tall = (32. - 13. * 1.75) / 2.;
        let checked = self.checked;
        let actions =
            div()
                .mt(px(20.))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap(px(8.))
                .child(
                    div()
                        .ml(px(-11.))
                        .mr_auto()
                        .flex()
                        .items_center()
                        .child(Checkbox::new("tmux-end-check", checked).small().on_click(
                            cx.listener(|this, _, _, cx| {
                                this.checked = !this.checked;
                                cx.notify();
                            }),
                        ))
                        .child(
                            label(asked.checkbox)
                                .size(body2.size)
                                .line_height(body2.line_height)
                                .color(p.text.secondary),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("tmux-end-cancel", "Cancel")
                                .color(ButtonColor::Inherit)
                                .padding_y(tall)
                                .on_click(cx.listener(|this, _, _, cx| this.end(false, cx))),
                        )
                        .child(
                            Button::new("tmux-end-confirm", asked.confirm_label)
                                .contained()
                                .color(ButtonColor::Error)
                                .padding_y(tall)
                                .on_click(cx.listener(|this, _, _, cx| this.end(true, cx))),
                        ),
                );
        let paper = dialog_paper(&theme)
            .id("tmux-end-dialog")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => {
                        cx.stop_propagation();
                        this.end(true, cx);
                    }
                    "escape" => {
                        cx.stop_propagation();
                        this.end(false, cx);
                    }
                    _ => {}
                }
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .w(px(360.))
            .p(px(20.))
            .child(
                div().mb(px(4.)).child(
                    paragraph(asked.title)
                        .size(17.)
                        .weight(h6.weight)
                        .line_height(17. * 1.6)
                        .color(p.text.primary),
                ),
            )
            .child(
                paragraph(asked.description)
                    .size(body2.size)
                    .line_height(body2.line_height)
                    .color(p.text.secondary),
            )
            .child(actions);
        let entity = cx.entity().downgrade();
        let dismiss: CloseHandler = Rc::new(move |_, cx| {
            let _ = entity.update(cx, |this, cx| this.end(false, cx));
        });
        modal_layer(window, "tmux-end-backdrop", paper, Some(dismiss))
    }
}

impl Render for TmuxDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = match &self.question {
            TmuxQuestion::EndSession { session } => {
                let asked = end_session_question(session);
                Some(self.render_end(asked, window, cx))
            }
            _ => self
                .prompts
                .render(|this: &mut Self| &mut this.prompts, window, cx),
        };
        div().size_0().children(overlay)
    }
}
