//! The questions about kept sessions as one dialog: a name, the question before something
//! ends on a server, what the close button of a tab does about its terminal, and whether a
//! link a program asks for is opened (the bodies of `client/src/components/DialogHost.tsx`
//! for `promptForText`, a `compact` `confirmAction` and `chooseTerminalClose`; the link
//! question is `question` of `client/src/rex-open.tsx` in a plain `confirmAction`).
//!
//! Whoever asks makes a [`RexDialog`] for a [`RexQuestion`] of [`super::actions`] or for the
//! [`RexOpenQuestion`] of [`super::open`], draws it over the window and acts on the
//! [`RexDialogEvent`] it emits. Nothing is done here: an answer goes to
//! [`super::actions::RexAsk::answer`], the answer about a link to
//! [`super::hub::RexHub::rex_open_answered`].

use std::rc::Rc;

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, Div, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, ScrollHandle, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use muxus_ui::label::{label, paragraph};
use muxus_ui::text::measure_text;
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, weight};
use muxus_ui::widgets::button::ButtonTint;
use muxus_ui::widgets::dialog::{CloseHandler, dialog_paper};
use muxus_ui::widgets::layer::modal_layer;
use muxus_ui::widgets::{Button, ButtonColor, Checkbox, IconButton, scrollbar};
use muxus_ui::zoom::unzoom;

use super::actions::{CloseQuestion, EndQuestion, NameQuestion, RexAnswer, RexQuestion};
use super::open::RexOpenQuestion;
use crate::features::sftp::dialogs::{DialogQueue, PromptOptions};

/// What is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexDialogQuestion {
    /// A question of [`super::actions`].
    Rex(RexQuestion),
    /// A link a program in a Rex terminal asks to have opened here.
    Link(RexOpenQuestion),
}

impl From<RexQuestion> for RexDialogQuestion {
    fn from(question: RexQuestion) -> Self {
        RexDialogQuestion::Rex(question)
    }
}

impl From<RexOpenQuestion> for RexDialogQuestion {
    fn from(question: RexOpenQuestion) -> Self {
        RexDialogQuestion::Link(question)
    }
}

/// How a question ended. The dialog is done once it said so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexDialogEvent {
    /// A question of [`super::actions`] was answered.
    Answered(RexAnswer),
    /// The gear beside the close choice: nothing is closed, and the settings open at
    /// Rex & tmux, where what the close button does is chosen.
    ChangeDefault,
    /// The link question was answered. `ticked`: links open without a question from now on
    /// ([`RexOpenQuestion::TICKED`]); only an agreement carries it.
    Link { confirmed: bool, ticked: bool },
}

impl RexDialogEvent {
    /// What [`super::actions::RexAsk::answer`] is given: the gear dismisses the question.
    /// Nothing for the link question, which is none of its questions.
    pub fn answer(&self) -> Option<RexAnswer> {
        match self {
            RexDialogEvent::Answered(answer) => Some(answer.clone()),
            RexDialogEvent::ChangeDefault => Some(RexAnswer::Dismissed),
            RexDialogEvent::Link { .. } => None,
        }
    }
}

/// The prompt of a name question (`promptForText` as `askName` and its neighbours call it).
pub fn name_prompt(question: &NameQuestion) -> PromptOptions {
    let asked = question.clone();
    PromptOptions {
        title: question.title.clone(),
        description: question.description.clone(),
        label: question.label.into(),
        initial_value: question.initial.clone(),
        placeholder: question.placeholder.clone(),
        confirm_label: question.confirm_label.into(),
        allow_empty: question.allow_empty,
        validate: Some(Rc::new(move |typed: &str| {
            asked.problem(typed).map(str::to_owned)
        })),
        ..PromptOptions::default()
    }
}

/// What a name prompt ends with: the name as it is handed on, or nothing when it was closed.
pub fn name_answer(question: &NameQuestion, typed: Option<String>) -> RexAnswer {
    typed
        .and_then(|typed| question.submitted(&typed))
        .map_or(RexAnswer::Dismissed, RexAnswer::Name)
}

/// What a key does while the question itself has the keyboard, with its box ticked or not:
/// Enter is the button the client puts the focus on, Escape leaves things as they are. A
/// name is typed into a prompt, which has keys of its own.
pub fn key_event(asked: &RexDialogQuestion, key: &str, checked: bool) -> Option<RexDialogEvent> {
    match (asked, key) {
        (RexDialogQuestion::Rex(RexQuestion::Name(_)), _) => None,
        (RexDialogQuestion::Rex(RexQuestion::End(_)), "enter") => {
            Some(RexDialogEvent::Answered(RexAnswer::Confirmed {
                dont_ask_again: checked,
            }))
        }
        // Detach has the focus: the terminal keeps running unless the person says otherwise.
        (RexDialogQuestion::Rex(RexQuestion::Close(_)), "enter") => {
            Some(RexDialogEvent::Answered(RexAnswer::Detach))
        }
        (RexDialogQuestion::Rex(_), "escape") => {
            Some(RexDialogEvent::Answered(RexAnswer::Dismissed))
        }
        (RexDialogQuestion::Link(_), "enter") => Some(RexDialogEvent::Link {
            confirmed: true,
            ticked: checked,
        }),
        (RexDialogQuestion::Link(_), "escape") => Some(RexDialogEvent::Link {
            confirmed: false,
            ticked: false,
        }),
        _ => None,
    }
}

/// Words of one weight that follow each other on a line of the link question's sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentenceRun {
    pub text: String,
    /// The host of the link, which stands out.
    pub bold: bool,
    /// A space stands between it and the run before it.
    pub spaced: bool,
}

/// The sentence of the link question in lines no wider than `width`, broken between words as
/// a browser breaks them, each line as its runs of plain and bold text. `measure` is the
/// width of some text, bold or not; `space` that of the space between two words.
pub fn sentence_lines(
    question: &RexOpenQuestion,
    width: f32,
    space: f32,
    measure: &dyn Fn(&str, bool) -> f32,
) -> Vec<Vec<SentenceRun>> {
    // Each word as the runs it is made of: what touches the host without a space stays with it.
    let mut words: Vec<Vec<(String, bool)>> = vec![Vec::new()];
    for (text, bold) in [
        (question.before_host.as_str(), false),
        (question.host.as_str(), true),
        (question.after_host.as_str(), false),
    ] {
        for (index, piece) in text.split(' ').enumerate() {
            if index > 0 {
                words.push(Vec::new());
            }
            if let (false, Some(word)) = (piece.is_empty(), words.last_mut()) {
                word.push((piece.to_owned(), bold));
            }
        }
    }
    let mut lines = Vec::new();
    let mut line: Vec<SentenceRun> = Vec::new();
    let mut used = 0.;
    for word in words.into_iter().filter(|word| !word.is_empty()) {
        let wide: f32 = word.iter().map(|(text, bold)| measure(text, *bold)).sum();
        if !line.is_empty() && used + space + wide > width {
            lines.push(std::mem::take(&mut line));
            used = 0.;
        }
        let spaced = !line.is_empty();
        used += wide + if spaced { space } else { 0. };
        for (index, (text, bold)) in word.into_iter().enumerate() {
            let spaced = spaced && index == 0;
            match line.last_mut() {
                Some(last) if last.bold == bold => {
                    if spaced {
                        last.text.push(' ');
                    }
                    last.text.push_str(&text);
                }
                _ => line.push(SentenceRun { text, bold, spaced }),
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// The link in the lines of its box, which breaks anywhere (`word-break: break-all`): as many
/// characters a line as fit.
pub fn link_lines(link: &str, columns: usize) -> Vec<String> {
    let characters: Vec<char> = link.chars().collect();
    characters
        .chunks(columns.max(1))
        .map(|line| line.iter().collect())
        .collect()
}

/// `maxWidth="xs"`: how wide the link question is where the window has the room.
const PAPER_WIDTH: f32 = 444.;
/// The paper of a short question (`closePaper`).
const COMPACT_WIDTH: f32 = 360.;
/// The type of the link in its box.
const LINK_SIZE: f32 = 11.5;
const LINK_LINE: f32 = 17.25;

/// One question, over the whole window.
pub struct RexDialog {
    asked: RexDialogQuestion,
    prompts: DialogQueue,
    /// The box of the question: **Don’t ask again**, or links without a question.
    checked: bool,
    focus: FocusHandle,
    link_scroll: ScrollHandle,
}

impl EventEmitter<RexDialogEvent> for RexDialog {}

impl Focusable for RexDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RexDialog {
    pub fn new(
        asked: impl Into<RexDialogQuestion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let asked = asked.into();
        let focus = cx.focus_handle();
        let mut prompts = DialogQueue::new();
        match &asked {
            RexDialogQuestion::Rex(RexQuestion::Name(question)) => {
                let typed = prompts.prompt(
                    name_prompt(question),
                    |this: &mut Self| &mut this.prompts,
                    window,
                    cx,
                );
                let question = question.clone();
                cx.spawn(async move |this, cx| {
                    let answer = name_answer(&question, typed.await);
                    let _ = this.update(cx, |_, cx| cx.emit(RexDialogEvent::Answered(answer)));
                })
                .detach();
            }
            // A confirmation is often reached from the keyboard, so the keyboard has to be
            // able to finish it: Enter commits, Escape keeps things as they are.
            _ => window.focus(&focus, cx),
        }
        Self {
            asked,
            prompts,
            checked: false,
            focus,
            link_scroll: ScrollHandle::new(),
        }
    }

    pub fn asked(&self) -> &RexDialogQuestion {
        &self.asked
    }

    /// What closing the dialog without an answer says.
    fn dismissed(&self) -> RexDialogEvent {
        match self.asked {
            RexDialogQuestion::Rex(_) => RexDialogEvent::Answered(RexAnswer::Dismissed),
            RexDialogQuestion::Link(_) => RexDialogEvent::Link {
                confirmed: false,
                ticked: false,
            },
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        // Enter presses a button that has the keyboard, and only that one.
        if key == "enter" && !self.focus.is_focused(window) {
            return;
        }
        if let Some(done) = key_event(&self.asked, key, self.checked) {
            cx.stop_propagation();
            cx.emit(done);
        }
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        self.checked = !self.checked;
        cx.notify();
    }

    /// The paper of a question, which holds the keyboard until a button takes it.
    fn paper(&self, id: &'static str, paper: Div, cx: &mut Context<Self>) -> Stateful<Div> {
        paper
            .id(id)
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.on_key(event, window, cx)
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }

    fn over_window(
        &self,
        id: &'static str,
        paper: impl IntoElement,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().downgrade();
        let dismissed = self.dismissed();
        let dismiss: CloseHandler = Rc::new(move |_, cx| {
            let dismissed = dismissed.clone();
            let _ = entity.update(cx, |_, cx| cx.emit(dismissed));
        });
        modal_layer(window, id, paper, Some(dismiss))
    }

    /// A button that says how the question ended.
    fn answer_button(
        &self,
        id: &'static str,
        text: &'static str,
        event: impl Fn(&Self) -> RexDialogEvent + 'static,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id, text).on_click(cx.listener(move |this, _, _, cx| {
            let event = event(this);
            cx.emit(event);
        }))
    }

    /// The compact confirmation (`ConfirmBody` with `compact`): a 360px paper with 20px
    /// around a 17px title, the consequence, and one row of the box to tick and the buttons.
    fn render_end(
        &mut self,
        asked: &EndQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let actions = compact_actions()
            .flex_wrap()
            .child(
                div()
                    .ml(px(-11.))
                    .mr_auto()
                    .flex()
                    .items_center()
                    .child(named(
                        "rex-end-check",
                        Checkbox::new("rex-end-check", self.checked)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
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
                    .child(named(
                        "rex-end-cancel",
                        self.answer_button(
                            "rex-end-cancel",
                            "Cancel",
                            |_| RexDialogEvent::Answered(RexAnswer::Dismissed),
                            cx,
                        )
                        .color(ButtonColor::Inherit)
                        .min_height(TALL_BUTTON),
                    ))
                    .child(named(
                        "rex-end-confirm",
                        self.answer_button(
                            "rex-end-confirm",
                            asked.confirm_label,
                            |this| {
                                RexDialogEvent::Answered(RexAnswer::Confirmed {
                                    dont_ask_again: this.checked,
                                })
                            },
                            cx,
                        )
                        .contained()
                        .disable_elevation()
                        .color(if asked.destructive {
                            ButtonColor::Error
                        } else {
                            ButtonColor::Primary
                        })
                        .min_height(TALL_BUTTON),
                    )),
            );
        let paper = self
            .paper("rex-end-dialog", compact_paper(&theme), cx)
            .child(div().mb(px(4.)).child(compact_title(&asked.title, &theme)))
            .child(
                paragraph(asked.description.clone())
                    .size(body2.size)
                    .line_height(body2.line_height)
                    .color(p.text.secondary),
            )
            .child(actions);
        self.over_window("rex-end-backdrop", paper, window, cx)
    }

    /// `TerminalCloseBody`: the terminal the tab shows and its session, the gear that leads to
    /// the setting, and the three ways on. Ending the terminal stands apart at the left, and
    /// Detach is where Enter lands.
    fn render_close(
        &mut self,
        asked: &CloseQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(compact_title(&asked.title, &theme)),
            )
            .child(
                div()
                    .flex_none()
                    .mr(px(-6.))
                    .debug_selector(|| "rex-close-settings".into())
                    .child(
                        IconButton::new("rex-close-settings", "SettingsOutlined")
                            .icon_size(18.)
                            .padding(5.)
                            .ink(p.text.secondary)
                            .tooltip(asked.settings_hint)
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(RexDialogEvent::ChangeDefault)),
                            ),
                    ),
            );
        let end = named(
            "rex-close-end",
            self.answer_button(
                "rex-close-end",
                asked.end_label,
                |_| RexDialogEvent::Answered(RexAnswer::End),
                cx,
            )
            .color(ButtonColor::Error)
            .tint(ButtonTint {
                ink: theme.status_text_color(Status::Error),
                border: None,
                background: Some(p.action.hover),
                hover_border: None,
                hover_background: Some(alpha(p.error.main, p.action.hover_opacity)),
            })
            .padding_x(10.)
            .min_height(TALL_BUTTON)
            .tooltip(asked.end_hint),
        );
        let actions = compact_actions()
            .child(div().mr_auto().child(end))
            .child(named(
                "rex-close-cancel",
                self.answer_button(
                    "rex-close-cancel",
                    asked.cancel_label,
                    |_| RexDialogEvent::Answered(RexAnswer::Dismissed),
                    cx,
                )
                .color(ButtonColor::Inherit)
                .min_height(TALL_BUTTON),
            ))
            .child(named(
                "rex-close-detach",
                self.answer_button(
                    "rex-close-detach",
                    asked.detach_label,
                    |_| RexDialogEvent::Answered(RexAnswer::Detach),
                    cx,
                )
                .contained()
                .disable_elevation()
                .padding_x(16.)
                .min_height(TALL_BUTTON)
                .tooltip(asked.detach_hint),
            ));
        let paper = self
            .paper("rex-close-dialog", compact_paper(&theme), cx)
            .child(heading)
            .child(
                div().mt(px(4.)).child(
                    paragraph(asked.session.clone())
                        .size(body2.size)
                        .line_height(body2.line_height)
                        .color(p.text.secondary),
                ),
            )
            .child(actions);
        self.over_window("rex-close-backdrop", paper, window, cx)
    }

    /// The link question: where the link leads in a sentence, the whole link in a box of
    /// its own that wraps anywhere and scrolls, and the box that turns the question off.
    fn render_link(
        &mut self,
        asked: &RexOpenQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let h6 = theme.typography.h6;
        let paper_width = (unzoom(window.viewport_size().width) - 64.).min(PAPER_WIDTH);
        // Inside the paper's border and the 24px beside the text.
        let text_width = paper_width - 2. - 48.;
        let (sentence, link) = {
            let measure = |text: &str, bold: bool| {
                let weight = if bold { weight::BOLD } else { body2.weight };
                measure_text(window, text, fonts::UI, body2.size, weight)
            };
            let space = measure("x x", false) - measure("xx", false);
            let advance = measure_text(window, "0000000000", fonts::MONO, LINK_SIZE, 400.) / 10.;
            let columns = ((text_width - 16.) / advance.max(1.)).floor().max(1.) as usize;
            (
                sentence_lines(asked, text_width, space, &measure)
                    .into_iter()
                    .map(|line| (line, space))
                    .collect::<Vec<_>>(),
                link_lines(&asked.link, columns),
            )
        };
        let sentence =
            // The lines share the height the type gives them together: a line rounded to
            // whole pixels on its own would add up to less.
            div()
                .flex()
                .flex_col()
                .h(px(sentence.len() as f32 * body2.line_height))
                .children(sentence.into_iter().map(|(line, space)| {
                    let row = div().flex_1().min_h_0().flex().items_center();
                    row.children(line.into_iter().map(|run| {
                        div().flex_none().when_spaced(run.spaced, space).child(
                            label(run.text)
                                .size(body2.size)
                                .line_height(body2.line_height)
                                .weight(if run.bold { weight::BOLD } else { body2.weight })
                                .color(p.text.secondary),
                        )
                    }))
                }));
        let link = div()
            .relative()
            .mt(px(12.))
            .child(
                div()
                    .id("rex-link-box")
                    .track_scroll(&self.link_scroll)
                    .overflow_y_scroll()
                    .max_h(px(120.))
                    .p(px(8.))
                    .rounded(px(8.))
                    .bg(p.action.hover)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .h(px(link.len() as f32 * LINK_LINE))
                            .children(link.into_iter().map(|line| {
                                div().flex_1().min_h_0().flex().items_center().child(
                                    label(line)
                                        .family(fonts::MONO)
                                        .size(LINK_SIZE)
                                        .line_height(LINK_LINE)
                                        .color(p.text.primary),
                                )
                            })),
                    ),
            )
            .child(scrollbar::vertical(&self.link_scroll, &theme));
        let content = div()
            .flex()
            .flex_col()
            .px(px(24.))
            .pb(px(20.))
            .child(sentence)
            .child(link)
            .child(
                div()
                    .mt(px(8.))
                    .ml(px(-11.))
                    .flex()
                    .items_center()
                    .child(named(
                        "rex-link-check",
                        Checkbox::new("rex-link-check", self.checked)
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    ))
                    .child(
                        label(asked.checkbox_label)
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.text.primary),
                    ),
            );
        let actions = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .p(px(8.))
            .child(named(
                "rex-link-cancel",
                self.answer_button(
                    "rex-link-cancel",
                    "Cancel",
                    |_| RexDialogEvent::Link {
                        confirmed: false,
                        ticked: false,
                    },
                    cx,
                ),
            ))
            .child(named(
                "rex-link-open",
                self.answer_button(
                    "rex-link-open",
                    asked.confirm_label,
                    |this| RexDialogEvent::Link {
                        confirmed: true,
                        ticked: this.checked,
                    },
                    cx,
                )
                .contained(),
            ));
        let paper = self
            .paper("rex-link-dialog", div(), cx)
            .m(px(32.))
            .w(px(paper_width))
            .child(
                dialog_paper(&theme)
                    .w(relative(1.))
                    .child(
                        div()
                            .px(px(24.))
                            .py(px(16.))
                            .h(px(32. + h6.line_height))
                            .child(
                                label(asked.title)
                                    .size(h6.size)
                                    .weight(h6.weight)
                                    .line_height(h6.line_height)
                                    .tracking(-0.2)
                                    .color(p.text.primary),
                            ),
                    )
                    .child(content)
                    .child(actions),
            );
        self.over_window("rex-link-backdrop", paper, window, cx)
    }
}

/// A control under the name a test finds it by.
fn named(name: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex_none()
        .debug_selector(|| name.into())
        .child(control)
}

/// `'& button': { minHeight: 32 }` of `closeActions`.
const TALL_BUTTON: f32 = 32.;
/// The line of a short question's heading: `17px * 1.6` in whole pixels.
const COMPACT_TITLE_LINE: f32 = 27.;

/// `closePaper`: 360px wide with 20px around what it holds.
fn compact_paper(theme: &Theme) -> Div {
    dialog_paper(theme).w(px(COMPACT_WIDTH)).p(px(20.))
}

/// The heading of a short question: the h6 at 17px, wrapped where it has to be. Its line is
/// 27.2px in the client; a measured line is laid out in whole pixels, rounded up, so it is
/// asked for at 27 and not taken for 28.
fn compact_title(title: &str, theme: &Theme) -> impl IntoElement + use<> {
    let h6 = theme.typography.h6;
    paragraph(title.to_owned())
        .size(17.)
        .weight(h6.weight)
        .line_height(COMPACT_TITLE_LINE)
        .color(theme.palette.text.primary)
}

/// `closeActions`: the buttons 20px beneath the text and 8px apart, at the right.
fn compact_actions() -> Div {
    div()
        .mt(px(20.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.))
}

/// The space before a run that follows another on its line.
trait Spaced: Styled + Sized {
    fn when_spaced(self, spaced: bool, space: f32) -> Self {
        if spaced { self.ml(px(space)) } else { self }
    }
}

impl Spaced for Div {}

impl Render for RexDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = match self.asked.clone() {
            RexDialogQuestion::Rex(RexQuestion::Name(_)) => {
                self.prompts
                    .render(|this: &mut Self| &mut this.prompts, window, cx)
            }
            RexDialogQuestion::Rex(RexQuestion::End(asked)) => {
                Some(self.render_end(&asked, window, cx))
            }
            RexDialogQuestion::Rex(RexQuestion::Close(asked)) => {
                Some(self.render_close(&asked, window, cx))
            }
            RexDialogQuestion::Link(asked) => Some(self.render_link(&asked, window, cx)),
        };
        div().size_0().children(overlay)
    }
}

#[cfg(test)]
mod tests {
    use muxus_core::rex::SessionServer;

    use super::*;

    fn name(server: SessionServer, allow_empty: bool) -> NameQuestion {
        NameQuestion {
            title: "Rename deploys".into(),
            description: Some("Every client of the session shows the name.".into()),
            label: "Name",
            placeholder: Some("Leave empty and tmux picks one".into()),
            initial: "deploys".into(),
            allow_empty,
            confirm_label: "Rename",
            server,
        }
    }

    fn end() -> RexDialogQuestion {
        RexQuestion::End(EndQuestion {
            title: "End deploys?".into(),
            description: "Its terminal closes.".into(),
            confirm_label: "End session",
            compact: true,
            destructive: true,
            checkbox: "Don’t ask again",
        })
        .into()
    }

    fn close() -> RexDialogQuestion {
        RexQuestion::Close(CloseQuestion {
            title: "Close “vim”?".into(),
            name: "vim".into(),
            session: "Rex session “work” on build-01".into(),
            end_label: "End terminal",
            end_hint: "Stop this terminal’s programs for everyone",
            cancel_label: "Cancel",
            detach_label: "Detach",
            detach_hint: "Keep this terminal running",
            settings_hint: "Change default…",
        })
        .into()
    }

    fn link(after_host: &str) -> RexOpenQuestion {
        RexOpenQuestion {
            title: "Open this link?",
            before_host: "A program in work asks to open a page on ".into(),
            host: "auth.example.net".into(),
            after_host: after_host.into(),
            link: "https://auth.example.net/device?user_code=WDJB-MJHT".into(),
            confirm_label: "Open",
            checkbox_label: "Open links from Rex terminals without asking",
        }
    }

    #[test]
    fn a_name_question_becomes_the_prompt_of_the_client() {
        let question = name(SessionServer::Tmux, true);
        let prompt = name_prompt(&question);
        assert_eq!(prompt.title, "Rename deploys");
        assert_eq!(
            prompt.description.as_deref(),
            Some("Every client of the session shows the name.")
        );
        assert_eq!(prompt.label, "Name");
        assert_eq!(prompt.initial_value, "deploys");
        assert_eq!(
            prompt.placeholder.as_deref(),
            Some("Leave empty and tmux picks one")
        );
        assert_eq!(prompt.confirm_label, "Rename");
        assert!(prompt.allow_empty);
        // What tmux does not take for a name is said beneath the field, and holds the button.
        let (entered, problem, submittable) = prompt.evaluate(" a#b ");
        assert_eq!(entered, "a#b");
        assert_eq!(
            problem.as_deref(),
            Some("tmux reads # as the start of a format: leave it out.")
        );
        assert!(!submittable);
        assert!(prompt.evaluate("").2);
        // Rex takes any name, and a session is not renamed to nothing.
        let prompt = name_prompt(&name(SessionServer::Rex, false));
        assert_eq!(prompt.evaluate("a#b"), ("a#b".into(), None, true));
        assert!(!prompt.evaluate("  ").2);
    }

    #[test]
    fn a_name_prompt_hands_back_the_name_or_nothing() {
        let question = name(SessionServer::Rex, true);
        assert_eq!(
            name_answer(&question, Some("  nightly ".into())),
            RexAnswer::Name("nightly".into())
        );
        assert_eq!(
            name_answer(&question, Some(String::new())),
            RexAnswer::Name(String::new())
        );
        assert_eq!(name_answer(&question, None), RexAnswer::Dismissed);
        let question = name(SessionServer::Rex, false);
        assert_eq!(
            name_answer(&question, Some(" ".into())),
            RexAnswer::Dismissed
        );
    }

    #[test]
    fn enter_is_the_button_in_focus_and_escape_changes_nothing() {
        let named = RexQuestion::Name(name(SessionServer::Rex, true)).into();
        assert_eq!(key_event(&named, "enter", false), None);
        assert_eq!(key_event(&named, "escape", false), None);

        assert_eq!(
            key_event(&end(), "enter", false),
            Some(RexDialogEvent::Answered(RexAnswer::Confirmed {
                dont_ask_again: false
            }))
        );
        assert_eq!(
            key_event(&end(), "enter", true),
            Some(RexDialogEvent::Answered(RexAnswer::Confirmed {
                dont_ask_again: true
            }))
        );
        // The box is forgotten with the question.
        assert_eq!(
            key_event(&end(), "escape", true),
            Some(RexDialogEvent::Answered(RexAnswer::Dismissed))
        );

        // Detach has the focus: Enter never ends a terminal.
        assert_eq!(
            key_event(&close(), "enter", false),
            Some(RexDialogEvent::Answered(RexAnswer::Detach))
        );
        assert_eq!(
            key_event(&close(), "escape", false),
            Some(RexDialogEvent::Answered(RexAnswer::Dismissed))
        );

        let asked: RexDialogQuestion = link(" in your browser.").into();
        assert_eq!(
            key_event(&asked, "enter", true),
            Some(RexDialogEvent::Link {
                confirmed: true,
                ticked: true
            })
        );
        assert_eq!(
            key_event(&asked, "escape", true),
            Some(RexDialogEvent::Link {
                confirmed: false,
                ticked: false
            })
        );
        assert_eq!(key_event(&asked, "a", false), None);
    }

    #[test]
    fn the_gear_dismisses_the_question_it_stands_beside() {
        assert_eq!(
            RexDialogEvent::ChangeDefault.answer(),
            Some(RexAnswer::Dismissed)
        );
        assert_eq!(
            RexDialogEvent::Answered(RexAnswer::End).answer(),
            Some(RexAnswer::End)
        );
        assert_eq!(
            RexDialogEvent::Link {
                confirmed: true,
                ticked: false
            }
            .answer(),
            None
        );
    }

    /// Every character as wide as the next: 1 plain, 2 bold.
    fn by_the_letter(text: &str, bold: bool) -> f32 {
        text.chars().count() as f32 * if bold { 2. } else { 1. }
    }

    fn texts(lines: &[Vec<SentenceRun>]) -> Vec<Vec<(&str, bool, bool)>> {
        lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|run| (run.text.as_str(), run.bold, run.spaced))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_sentence_of_a_link_wraps_between_words_with_its_host_in_bold() {
        let question = link(" in your browser.");
        // Wide enough for all of it: three runs on one line.
        let lines = sentence_lines(&question, 1000., 1., &by_the_letter);
        assert_eq!(
            texts(&lines),
            [vec![
                ("A program in work asks to open a page on", false, false),
                ("auth.example.net", true, true),
                ("in your browser.", false, true),
            ]]
        );
        // "A program in work asks to open a page on" is 40 wide; the host, at 32, goes to the
        // next line with what follows it, and the space before it is not carried over.
        let lines = sentence_lines(&question, 50., 1., &by_the_letter);
        assert_eq!(
            texts(&lines),
            [
                vec![("A program in work asks to open a page on", false, false)],
                vec![
                    ("auth.example.net", true, false),
                    ("in your browser.", false, true)
                ],
            ]
        );
        // A full stop right after the host stays with it.
        let lines = sentence_lines(&link(". Port 8976 is forwarded."), 45., 1., &by_the_letter);
        assert_eq!(
            texts(&lines),
            [
                vec![("A program in work asks to open a page on", false, false)],
                vec![
                    ("auth.example.net", true, false),
                    (". Port 8976", false, false)
                ],
                vec![("is forwarded.", false, false)],
            ]
        );
        // A word wider than the line stands on a line of its own.
        let lines = sentence_lines(&question, 10., 1., &by_the_letter);
        assert!(lines.iter().any(|line| line.len() == 1 && line[0].bold));
    }

    #[test]
    fn the_link_breaks_anywhere_in_its_box() {
        assert_eq!(
            link_lines("https://auth.example.net/device", 12),
            ["https://auth", ".example.net", "/device"]
        );
        assert_eq!(link_lines("http://a/", 54), ["http://a/"]);
        assert_eq!(link_lines("abc", 0), ["a", "b", "c"]);
        assert!(link_lines("", 10).is_empty());
    }
}
