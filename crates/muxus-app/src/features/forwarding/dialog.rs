//! The frame the two forward dialogs share (`client/src/components/ForwardDialog.tsx`) and
//! the first of them: "Forward on …", a forward on a connection that is open, gone when
//! its session ends (`SessionForwardDialog` in `ForwardingPanel.tsx`). The other one, the
//! tunnel editor, is in [`super::tunnel_editor`].

use std::rc::Rc;

use muxus_core::api::ConfigForward;
use muxus_ui::gpui_kit::prelude::*;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, Entity, EventEmitter, FocusHandle, Focusable,
    Hsla, KeyDownEvent, SharedString, Subscription, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, TextVariant, Theme};
use muxus_ui::widgets::button::ButtonTint;
use muxus_ui::widgets::dialog::{CloseHandler, dialog_paper, modal};
use muxus_ui::widgets::typography::{VariantExt, body2, h6, para, text};
use muxus_ui::widgets::{Button, ButtonColor, IconButton};
use muxus_ui::zoom::unzoom;

use super::rule::ForwardDraft;
use super::rule_form::{ForwardRuleForm, ForwardRuleFormEvent};

/// `width: 720`, kept `m: 1.5` from the window's edges.
pub const DIALOG_WIDTH: f32 = 720.;
const DIALOG_MARGIN: f32 = 12.;
/// The title row: `gap: 1.5, py: 2.5, px: 3`.
const TITLE_GAP: f32 = 12.;
const TITLE_PADDING_Y: f32 = 20.;
const PADDING_X: f32 = 24.;
/// The close button beside the title (`size="small"`: the icon and 5px around it).
const CLOSE_BUTTON: f32 = 29.;
/// What a character of the title block takes of its font size at most, on average.
const TITLE_CHAR: f32 = 0.62;
/// `DialogContent` under a title: no padding above but the 12px the theme takes back for
/// the label of a field at the very top, and 20px below.
const CONTENT_TOP: f32 = 12.;
const CONTENT_BOTTOM: f32 = 20.;
/// `DialogActions`: `py: 2`, the buttons 8px apart.
const ACTIONS_PADDING_Y: f32 = 16.;
const ACTIONS_GAP: f32 = 8.;
/// The buttons of the actions: `px: 2`, and `py: 0.875` for the one that starts, `py: 0.75`
/// for the one that only saves.
const ACTION_PADDING_X: f32 = 16.;
const START_PADDING_Y: f32 = 7.;
const SAVE_PADDING_Y: f32 = 6.;

/// "Stops when this session ends. Save it as a tunnel to keep it."
pub const SESSION_FORWARD_DESCRIPTION: &str =
    "Stops when this session ends. Save it as a tunnel to keep it.";

/// What a forward dialog shows in the frame.
pub struct ForwardDialogParts {
    pub title: SharedString,
    pub description: SharedString,
    pub content: AnyElement,
    /// The buttons at the right of the actions; Cancel is the frame's.
    pub actions: Vec<AnyElement>,
}

/// `ForwardDialog`: the paper with its title, description, close button, the content
/// (which scrolls) and the actions under a line. `on_close` is the close button, Cancel,
/// Escape and a press beside the paper.
pub fn forward_dialog(
    theme: &Theme,
    window: &Window,
    parts: ForwardDialogParts,
    on_close: CloseHandler,
) -> impl IntoElement + use<> {
    let p = theme.palette;
    let viewport = window.viewport_size();
    let width = DIALOG_WIDTH.min(unzoom(viewport.width) - 2. * DIALOG_MARGIN);
    let max_height = unzoom(viewport.height) - 2. * DIALOG_MARGIN;
    let (close, cancel, beside) = (on_close.clone(), on_close.clone(), on_close);
    let room = width - 2. * PADDING_X - TITLE_GAP - CLOSE_BUTTON;
    let title = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(TITLE_GAP))
        .py(px(TITLE_PADDING_Y))
        .px(px(PADDING_X))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(title_line(parts.title, h6(), p.text.primary, room))
                // The description stands in the title's element and takes its tracking.
                .child(title_line(
                    parts.description,
                    body2().tracking(h6().letter_spacing),
                    p.text.secondary,
                    room,
                )),
        )
        .child(
            IconButton::new("forward-dialog-close", "CloseRounded")
                .ink(p.text.secondary)
                .on_click(move |_, window, cx| close(window, cx)),
        );
    let content = div()
        .id("forward-dialog-content")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(PADDING_X))
        .pt(px(CONTENT_TOP))
        .mt(px(-CONTENT_TOP))
        .pb(px(CONTENT_BOTTOM))
        .child(parts.content);
    let actions = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_end()
        .gap(px(ACTIONS_GAP))
        .px(px(PADDING_X))
        .py(px(ACTIONS_PADDING_Y))
        .border_t_1()
        .border_color(p.divider)
        .child(
            div().mr_auto().child(
                Button::new("forward-dialog-cancel", "Cancel")
                    .color(ButtonColor::Inherit)
                    .tint(ButtonTint {
                        ink: p.text.secondary,
                        border: None,
                        background: None,
                        hover_border: None,
                        hover_background: Some(muxus_ui::color::alpha(
                            p.text.secondary,
                            p.action.hover_opacity,
                        )),
                    })
                    .on_click(move |_, window, cx| cancel(window, cx)),
            ),
        )
        .children(parts.actions);
    modal(
        dialog_paper(theme)
            .w(px(width))
            .max_h(px(max_height))
            .child(title)
            .child(content)
            .child(actions),
        Some(beside),
    )
}

/// A line of the title block. The kit tracks single lines only: words that stand on one
/// line of `room` pixels take the title's tracking, longer ones wrap without it.
fn title_line(content: SharedString, variant: TextVariant, color: Hsla, room: f32) -> AnyElement {
    let needed = content.chars().count() as f32 * variant.size * TITLE_CHAR;
    if needed <= room {
        text(content, variant, color).into_any_element()
    } else {
        para(content, variant, color).into_any_element()
    }
}

/// The button that starts something (`variant="contained" disableElevation` with an icon
/// before its words).
pub fn start_action(
    theme: &Theme,
    id: impl Into<ElementId>,
    words: impl Into<SharedString>,
    icon: &'static str,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let button = Button::new(id, words)
        .start_icon(icon)
        .padding_x(ACTION_PADDING_X)
        .padding_y(START_PADDING_Y);
    // A contained button of the kit is raised; this one lies flat.
    if disabled {
        button.contained().disabled(true)
    } else {
        button.tint(ButtonTint {
            ink: p.primary.contrast_text,
            border: None,
            background: Some(p.primary.main),
            hover_border: None,
            hover_background: Some(p.primary.dark),
        })
    }
    .on_click(on_click)
    .into_any_element()
}

/// The button that only saves (`variant="outlined" color="inherit"` in the divider's
/// colour).
pub fn save_action(
    theme: &Theme,
    id: impl Into<ElementId>,
    words: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let button = Button::new(id, words)
        .outlined()
        .color(ButtonColor::Inherit)
        .padding_x(ACTION_PADDING_X)
        .padding_y(SAVE_PADDING_Y);
    if disabled {
        button.disabled(true)
    } else {
        button.tint(ButtonTint {
            ink: p.text.primary,
            border: Some(p.divider),
            background: None,
            hover_border: Some(p.divider),
            hover_background: Some(muxus_ui::color::alpha(
                p.text.primary,
                p.action.hover_opacity,
            )),
        })
    }
    .on_click(on_click)
    .into_any_element()
}

/// What the person decided in "Forward on …".
#[derive(Clone, Debug, PartialEq)]
pub enum SessionForwardEvent {
    Close,
    /// Start this rule on the connection.
    Start(ConfigForward),
}

/// `SessionForwardDialog`: the rule form with Start, for a connection that is open.
pub struct SessionForwardDialog {
    target: SharedString,
    form: Entity<ForwardRuleForm>,
    /// The forward is being started (`adhocStart.isPending`).
    busy: bool,
    focus: FocusHandle,
    _form: Subscription,
}

impl EventEmitter<SessionForwardEvent> for SessionForwardDialog {}

impl Focusable for SessionForwardDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SessionForwardDialog {
    /// The dialog for the connection to `target`, its cursor in the listening port.
    pub fn new(
        target: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let target = target.into();
        let server = target.clone();
        let form = cx.new(|cx| {
            let form = ForwardRuleForm::new(ForwardDraft::default(), server, window, cx);
            form.focus_first(window, cx);
            form
        });
        let subscription = cx.subscribe_in(
            &form,
            window,
            |this, _, event: &ForwardRuleFormEvent, window, cx| {
                if *event == ForwardRuleFormEvent::Submit {
                    this.submit(window, cx);
                }
            },
        );
        Self {
            target,
            form,
            busy: false,
            focus: cx.focus_handle(),
            _form: subscription,
        }
    }

    pub fn form(&self) -> &Entity<ForwardRuleForm> {
        &self.form
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        if self.busy != busy {
            self.busy = busy;
            cx.notify();
        }
    }

    /// Start, or Enter in a field: the rule if it is a whole one, otherwise what is
    /// missing.
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.form.read(cx).rule() {
            Some(rule) => cx.emit(SessionForwardEvent::Start(rule)),
            None => self
                .form
                .update(cx, |form, cx| form.report_errors(window, cx)),
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            cx.emit(SessionForwardEvent::Close);
        }
    }
}

impl Render for SessionForwardDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let entity = cx.entity().downgrade();
        let start = entity.clone();
        let close: CloseHandler = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = entity.update(cx, |_, cx| cx.emit(SessionForwardEvent::Close));
        });
        let parts = ForwardDialogParts {
            title: format!("Forward on {}", self.target).into(),
            description: SESSION_FORWARD_DESCRIPTION.into(),
            content: self.form.clone().into_any_element(),
            actions: vec![start_action(
                &theme,
                "session-forward-start",
                "Start",
                "PlayArrow",
                self.busy,
                move |_, window, cx| {
                    let _ = start.update(cx, |this, cx| this.submit(window, cx));
                },
            )],
        };
        div()
            .id("session-forward")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(forward_dialog(&theme, window, parts, close))
    }
}
