//! Confirmations: `ConfirmBody` of `client/src/components/DialogHost.tsx`.
//! Every confirmation has the same anatomy: title, plain-language
//! consequence, Cancel on the left of the committing button. Enter commits,
//! Escape keeps things as they are. A `compact` one is a short message in a
//! narrow paper, with its tick box alongside the buttons.

use std::rc::Rc;

use muxus_app::state::session_actions::{DONT_ASK_AGAIN, DontAskAgain, Question};
use muxus_ui::gpui_kit::{
    AnyElement, Context, Div, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::dialog::{
    compact_dialog_actions, compact_dialog_paper, compact_dialog_title, modal,
};
use muxus_ui::widgets::{Button, ButtonColor, Checkbox, Dialog, DialogWidth};

/// What a confirmed request does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    /// Close these tabs: ending their live sessions was confirmed.
    CloseTabs(Vec<String>),
    /// Close this pane: ending its live sessions was confirmed.
    ClosePane(String),
    /// Losing unsaved files was confirmed; the live sessions are asked about next.
    DiscardAndCloseTabs(Vec<String>),
    DiscardAndClosePane(String),
    /// Replace every remote connection.
    ForceReconnectAll,
    /// Replace one tab's connection.
    ForceReconnect(String),
    /// Replace connections after unsaved files were confirmed lost.
    DiscardAndForceReconnectAll,
    DiscardAndForceReconnect(String),
    /// Delete these hosts (by key).
    DeleteHosts(Vec<String>),
    DeleteFolder {
        key: String,
        path: String,
        label: String,
    },
}

/// `confirmAction`'s options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmRequest {
    pub title: String,
    pub description: Option<String>,
    pub confirm_label: String,
    pub destructive: bool,
    /// A "Don't ask again" style checkbox, applied when confirmed.
    pub checkbox: Option<String>,
    pub action: ConfirmAction,
}

impl ConfirmRequest {
    /// One of the model's questions, with what its yes does.
    pub fn of(question: &Question, action: ConfirmAction) -> Self {
        Self {
            title: question.title.clone(),
            description: Some(question.description.clone()).filter(|text| !text.is_empty()),
            confirm_label: question.confirm_label.clone(),
            destructive: question.destructive,
            checkbox: question.dont_ask_again.map(|_| DONT_ASK_AGAIN.to_owned()),
            action,
        }
    }
}

/// The answer: confirmed (with the checkbox state) or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmEvent {
    Confirmed { checked: bool },
    Cancelled,
}

pub struct ConfirmDialog {
    pub request: ConfirmRequest,
    /// `compact`: a short message with the tick box alongside the buttons.
    compact: bool,
    /// The preference a ticked box switches off (`checkbox.onChecked`).
    dont_ask_again: Option<DontAskAgain>,
    checked: bool,
    focus: FocusHandle,
}

impl EventEmitter<ConfirmEvent> for ConfirmDialog {}

impl Focusable for ConfirmDialog {
    fn focus_handle(&self, _: &muxus_ui::gpui_kit::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ConfirmDialog {
    pub fn new(request: ConfirmRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            request,
            compact: false,
            dont_ask_again: None,
            checked: false,
            focus,
        }
    }

    /// One of the model's questions: its shape and what its tick box is bound to come with it.
    pub fn asking(
        question: &Question,
        action: ConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            compact: question.compact,
            dont_ask_again: question.dont_ask_again,
            ..Self::new(ConfirmRequest::of(question, action), window, cx)
        }
    }

    #[cfg(test)]
    pub fn is_compact(&self) -> bool {
        self.compact
    }

    /// The preference a yes with the box ticked switches off.
    pub fn dont_ask_again(&self) -> Option<DontAskAgain> {
        self.dont_ask_again
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "enter" => {
                cx.stop_propagation();
                cx.emit(ConfirmEvent::Confirmed {
                    checked: self.checked,
                });
            }
            "escape" => {
                cx.stop_propagation();
                cx.emit(ConfirmEvent::Cancelled);
            }
            _ => {}
        }
    }

    /// The tick box and its label (`FormControlLabel` around a small `Checkbox`): a click on
    /// either ticks it. Beside the buttons of a `compact` question the label is secondary text.
    fn checkbox(&self, text: &str, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let body2 = theme.typography.body2;
        let toggle = |this: &mut Self, cx: &mut Context<Self>| {
            this.checked = !this.checked;
            cx.notify();
        };
        div()
            // The box's own padding hangs into the margin, as MUI's label has it.
            .ml(px(-11.))
            .flex()
            .items_center()
            .child(
                Checkbox::new("confirm-checkbox", self.checked)
                    .small()
                    .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
            )
            .child(
                div()
                    .id("confirm-checkbox-label")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
                    .child(
                        label(text.to_owned())
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(if self.compact {
                                theme.palette.text.secondary
                            } else {
                                theme.palette.text.primary
                            }),
                    ),
            )
    }

    /// Cancel on the left of the committing button.
    fn buttons(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let mut cancel = Button::new("confirm-cancel", "Cancel")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(ConfirmEvent::Cancelled)));
        let mut confirm = Button::new("confirm-commit", self.request.confirm_label.clone())
            .contained()
            .color(if self.request.destructive {
                ButtonColor::Error
            } else {
                ButtonColor::Primary
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.emit(ConfirmEvent::Confirmed {
                    checked: this.checked,
                })
            }));
        if self.compact {
            // `closeActions`: buttons at least 32px tall, which a small button's line of
            // 22.75px reaches with this padding; Cancel in the text's own ink.
            cancel = cancel.color(ButtonColor::Inherit).padding_y(COMPACT_PAD);
            confirm = confirm.disable_elevation().padding_y(COMPACT_PAD);
        }
        [cancel.into_any_element(), confirm.into_any_element()]
    }
}

/// The block padding that makes a small button 32px tall.
const COMPACT_PAD: f32 = (32. - 13. * 1.75) / 2.;

impl Render for ConfirmDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let body2 = theme.typography.body2;
        let close = cx.entity().downgrade();
        let on_close = move |_: &mut Window, cx: &mut muxus_ui::gpui_kit::App| {
            let _ = close.update(cx, |_, cx| cx.emit(ConfirmEvent::Cancelled));
        };
        let description = self.request.description.clone().map(|description| {
            paragraph(description)
                .size(body2.size)
                .line_height(body2.line_height)
                .color(theme.palette.text.secondary)
        });
        let checkbox = self
            .request
            .checkbox
            .clone()
            .map(|text| self.checkbox(&text, cx));
        let buttons = self.buttons(cx);
        let dialog = if self.compact {
            let mut actions = compact_dialog_actions();
            if let Some(checkbox) = checkbox {
                actions = actions.child(checkbox.mr_auto());
            }
            let paper = compact_dialog_paper(&theme)
                .child(
                    compact_dialog_title(&theme)
                        .mb(px(4.))
                        .child(self.request.title.clone()),
                )
                .children(description)
                .child(actions.child(div().flex().gap(px(8.)).children(buttons)));
            modal(paper, Some(Rc::new(on_close))).into_any_element()
        } else {
            let mut dialog = Dialog::new()
                .title(self.request.title.clone())
                .max_width(DialogWidth::Xs)
                .full_width()
                .on_close(on_close);
            if let Some(description) = description {
                dialog = dialog.content(description);
            }
            if let Some(checkbox) = checkbox {
                dialog = dialog.content(checkbox.mt(px(8.)));
            }
            let [cancel, confirm] = buttons;
            dialog.action(cancel).action(confirm).into_any_element()
        };
        div()
            .id("confirm-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(dialog)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A question of the model keeps its words, and carries a tick box only where it names
    /// the preference the box switches off.
    #[test]
    fn a_question_of_the_model_keeps_its_words_and_its_tick_box() {
        let question = Question {
            title: "Close this tab?".into(),
            description: "This ends the terminal in “web-01”.".into(),
            confirm_label: "Close".into(),
            destructive: true,
            compact: true,
            dont_ask_again: Some(DontAskAgain::CloseConnected),
        };
        let request = ConfirmRequest::of(&question, ConfirmAction::CloseTabs(vec!["a".into()]));
        assert_eq!(request.title, "Close this tab?");
        assert_eq!(
            request.description.as_deref(),
            Some("This ends the terminal in “web-01”.")
        );
        assert_eq!(request.confirm_label, "Close");
        assert!(request.destructive);
        assert_eq!(request.checkbox.as_deref(), Some("Don’t ask again"));

        let plain = Question {
            dont_ask_again: None,
            description: String::new(),
            ..question
        };
        let request = ConfirmRequest::of(&plain, ConfirmAction::ForceReconnectAll);
        assert_eq!(request.checkbox, None);
        assert_eq!(request.description, None);
    }
}
