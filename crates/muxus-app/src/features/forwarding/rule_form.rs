//! The form a forward is written in (`client/src/components/ForwardRuleForm.tsx`): the
//! kind of forward, the diagram of its route and, under the machine that uses each, the
//! port it listens on and where it leads.
//!
//! One view serves the three editors: the "Forward on …" dialog, the tunnel editor and
//! the Forwarding section of the host editor. It keeps the draft (`useForwardRuleDraft`):
//! the one who shows it reads [`ForwardRuleForm::rule`] when the person is done, calls
//! [`ForwardRuleForm::report_errors`] when there is none yet, and hears
//! [`ForwardRuleFormEvent`] for what the person does in between.

use muxus_core::api::{ConfigForward, ForwardType};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::*;
use muxus_ui::gpui_kit::{
    Context, Div, Entity, EventEmitter, SharedString, Subscription, Window, div, px, relative,
};
use muxus_ui::theme::{ActiveTheme, Theme, Tone, fonts};
use muxus_ui::widgets::focus::{TabStop, ripple};
use muxus_ui::widgets::form_field::{FormField, field_height};
use muxus_ui::widgets::tooltip::{AnchorBounds, bounds_probe};
use muxus_ui::widgets::typography::{body2, button, code_size, mono, para, text};
use muxus_ui::zoom::unzoom;

use super::diagram::{Drawing, Hop, WIDE_ROUTE, hop_row, machine, route_row, ssh_link_row};
use super::rule::{
    DESTINATION_HOST_ERROR, FORWARD_KINDS, ForwardDraft, SOCKS_DESTINATION, diagram_names,
    digits_only, forward_flag, forward_rule, forward_typed, hop_port, listener_label,
    listener_placeholder, port_error, summary,
};

/// `spacing={1.5}` between the kinds and the route.
const GAP: f32 = 12.;
/// The row of kinds: `p: '3px'`, `borderRadius: 1.25`; a kind: `gap: 1, py: 0.75, px: 0.5`,
/// `borderRadius: 0.875`, `fontSize: 13`, its flag at 12.
const KINDS_PADDING: f32 = 3.;
const KINDS_RADIUS: f32 = 10.;
const KIND_GAP: f32 = 8.;
const KIND_PADDING_Y: f32 = 6.;
const KIND_PADDING_X: f32 = 4.;
const KIND_RADIUS: f32 = 7.;
const KIND_TEXT: f32 = 13.;
const KIND_FLAG_TEXT: f32 = 12.;
const KIND_FLAG_OPACITY: f32 = 0.85;
/// The route's box: `borderRadius: 1.5`, `p: 1.75`, from 520 px of width on `p: 2.25`.
const ROUTE_RADIUS: f32 = 12.;
const ROUTE_PADDING: f32 = 14.;
const ROUTE_PADDING_WIDE: f32 = 18.;
/// `mt: 2.25` over the fields and `mt: 1.5` over the sentence.
const FIELDS_TOP: f32 = 18.;
const SUMMARY_TOP: f32 = 12.;
/// The destination: the host and a port of `92px`, `gap: 1.25` apart; in a form of 300 px
/// or less `78px` and `gap: 1`.
const DESTINATION_PORT_WIDTH: f32 = 92.;
const DESTINATION_GAP: f32 = 10.;
const TIGHT_FORM: f32 = 300.;
const TIGHT_PORT_WIDTH: f32 = 78.;
const TIGHT_GAP: f32 = 8.;
/// `127.0.0.1:` before the listening port.
const LISTENER_ADDRESS: &str = "127.0.0.1:";

/// What the person did in the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForwardRuleFormEvent {
    /// The draft is another one now.
    Changed,
    /// Enter in one of its fields: add the rule, or start the forward.
    Submit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Listener,
    Host,
    Port,
}

/// `ForwardRuleForm` with the draft it edits.
pub struct ForwardRuleForm {
    draft: ForwardDraft,
    /// The SSH server's name in the diagram and in the sentence under it.
    server: SharedString,
    show_errors: bool,
    listener: Entity<InputState>,
    host: Entity<InputState>,
    port: Entity<InputState>,
    /// Where the form was painted last: its width picks the layout (`containerType:
    /// 'inline-size'`).
    painted: AnchorBounds,
    _inputs: Vec<Subscription>,
}

impl EventEmitter<ForwardRuleFormEvent> for ForwardRuleForm {}

impl ForwardRuleForm {
    /// The form on `draft`, for a forward through `server` (empty while there is none).
    pub fn new(
        draft: ForwardDraft,
        server: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = |value: &str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_owned();
            cx.new(|cx| InputState::new(window, cx).default_value(value))
        };
        let listener = input(&draft.bind_port, window, cx);
        let host = input(&draft.target_host, window, cx);
        let port = input(&draft.target_port, window, cx);
        let inputs = [
            (Field::Listener, &listener),
            (Field::Host, &host),
            (Field::Port, &port),
        ]
        .into_iter()
        .map(|(field, input)| {
            cx.subscribe_in(input, window, move |this, input, event, window, cx| {
                this.on_input(field, input, event, window, cx)
            })
        })
        .collect();
        Self {
            draft,
            server: server.into(),
            show_errors: false,
            listener,
            host,
            port,
            painted: AnchorBounds::default(),
            _inputs: inputs,
        }
    }

    /// `focusFirst`: the cursor in the listening port, where a dialog opens to be filled in.
    pub fn focus_first(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.listener
            .update(cx, |state, cx| state.focus(window, cx));
    }

    pub fn draft(&self) -> &ForwardDraft {
        &self.draft
    }

    /// `forwardRule(draft)`: the rule the form holds, once it is a whole one.
    pub fn rule(&self) -> Option<ConfigForward> {
        forward_rule(&self.draft)
    }

    /// `forwardTyped(draft)`: a rule was begun here and not added.
    pub fn typed(&self) -> bool {
        forward_typed(&self.draft)
    }

    pub fn shows_errors(&self) -> bool {
        self.show_errors
    }

    pub fn server(&self) -> &SharedString {
        &self.server
    }

    /// The server's name changed (the host of a tunnel as it is typed).
    pub fn set_server(&mut self, server: impl Into<SharedString>, cx: &mut Context<Self>) {
        let server = server.into();
        if self.server != server {
            self.server = server;
            cx.notify();
        }
    }

    /// Put another draft in the form (the editor's own copy changed under it).
    pub fn set_draft(&mut self, draft: ForwardDraft, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft == draft {
            return;
        }
        self.draft = draft;
        for (input, value) in [
            (&self.listener, &self.draft.bind_port),
            (&self.host, &self.draft.target_host),
            (&self.port, &self.draft.target_port),
        ] {
            if input.read(cx).value().as_ref() != value.as_str() {
                let value = value.clone();
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        cx.notify();
    }

    /// `reportErrors`: say what is missing and put the cursor in the first such field.
    pub fn report_errors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_errors(cx);
        self.focus_invalid(window, cx);
    }

    /// Say what is missing, for an editor with fields of its own above the form: it puts
    /// the cursor in the first of all that is wrong.
    pub fn show_errors(&mut self, cx: &mut Context<Self>) {
        if !self.show_errors {
            self.show_errors = true;
            cx.notify();
        }
    }

    /// Put the cursor in the first field that is wrong, if one is.
    pub fn focus_invalid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let draft = &self.draft;
        let first = if port_error(&draft.bind_port, true).is_some() {
            Some(&self.listener)
        } else if draft.kind == ForwardType::Dynamic {
            None
        } else if draft.target_host.trim().is_empty() {
            Some(&self.host)
        } else if port_error(&draft.target_port, true).is_some() {
            Some(&self.port)
        } else {
            None
        };
        let Some(input) = first.cloned() else {
            return false;
        };
        input.update(cx, |state, cx| state.focus(window, cx));
        true
    }

    /// `clearPorts`: after a rule was added, the next one starts from the same kind and
    /// destination host.
    pub fn clear_ports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_errors = false;
        let draft = ForwardDraft {
            bind_port: String::new(),
            target_port: String::new(),
            ..self.draft.clone()
        };
        if draft != self.draft {
            self.set_draft(draft, window, cx);
            cx.emit(ForwardRuleFormEvent::Changed);
        }
        cx.notify();
    }

    fn set_kind(&mut self, kind: ForwardType, cx: &mut Context<Self>) {
        if self.draft.kind != kind {
            self.draft.kind = kind;
            cx.emit(ForwardRuleFormEvent::Changed);
            cx.notify();
        }
    }

    fn on_input(
        &mut self,
        field: Field,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let typed = input.read(cx).value().to_string();
                // A port takes digits only.
                let value = match field {
                    Field::Host => typed.clone(),
                    Field::Listener | Field::Port => digits_only(&typed),
                };
                if value != typed {
                    let value = value.clone();
                    input.update(cx, |state, cx| state.set_value(value, window, cx));
                }
                let slot = match field {
                    Field::Listener => &mut self.draft.bind_port,
                    Field::Host => &mut self.draft.target_host,
                    Field::Port => &mut self.draft.target_port,
                };
                if *slot != value {
                    *slot = value;
                    cx.emit(ForwardRuleFormEvent::Changed);
                    cx.notify();
                }
            }
            InputEvent::PressEnter { .. } => cx.emit(ForwardRuleFormEvent::Submit),
            _ => {}
        }
    }

    /// The form's width as it was painted last, in CSS pixels. Before the first frame it
    /// is taken for a wide one: all three editors are.
    fn width(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<f32> {
        let painted = self.painted.clone();
        let used = painted.get();
        // The layout follows the width: once it is painted at another one, lay it out again.
        cx.on_next_frame(window, move |_, _, cx| {
            if painted.get().map(|bounds| bounds.size.width) != used.map(|bounds| bounds.size.width)
            {
                cx.notify();
            }
        });
        used.map(|bounds| unzoom(bounds.size.width))
    }

    /// `ToggleButtonGroup aria-label="Forwarding type"`: one of the three kinds.
    fn kinds(&self, theme: &Theme, wide: bool, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let dark = theme.mode.is_dark();
        let chosen_ink = if dark {
            p.primary.light
        } else {
            theme.tone_text_color(Tone::Primary)
        };
        let chosen_fill = alpha(p.primary.main, if dark { 0.14 } else { 0.08 });
        let chosen_edge = alpha(p.primary.main, 0.4);
        let hover = alpha(p.text.primary, p.action.hover_opacity);
        let variant = button(KIND_TEXT);
        let mut group = div()
            .w_full()
            .flex()
            .p(px(KINDS_PADDING))
            .bg(alpha(p.text.primary, 0.045))
            .border_1()
            .border_color(p.divider)
            .rounded(px(KINDS_RADIUS));
        for (index, (kind, name)) in FORWARD_KINDS.into_iter().enumerate() {
            let chosen = self.draft.kind == kind;
            let ink = if chosen { chosen_ink } else { p.text.secondary };
            let mut item = div()
                .id(("forward-kind", index))
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(KIND_GAP))
                .py(px(KIND_PADDING_Y))
                .px(px(KIND_PADDING_X))
                .border_1()
                .rounded(px(KIND_RADIUS))
                .cursor_pointer()
                .child(text(name, variant, ink).no_truncate());
            if wide {
                item = item.child(
                    mono(
                        forward_flag(kind),
                        KIND_FLAG_TEXT,
                        variant.line_height,
                        alpha(ink, KIND_FLAG_OPACITY),
                    )
                    .weight(variant.weight)
                    .no_truncate(),
                );
            }
            // The buttons of a group overlap by their border.
            if index > 0 {
                item = item.ml(px(-1.));
            }
            item = if chosen {
                item.bg(chosen_fill).border_color(chosen_edge)
            } else {
                item.border_color(alpha(p.text.primary, 0.))
                    .hover(move |style| style.bg(hover))
            };
            group = group.child(
                item.tab_stop_with_ripple(ripple(ink, None), false)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_kind(kind, cx))),
            );
        }
        group
    }

    /// A field on paper (`'& .MuiOutlinedInput-root': { bgcolor: 'background.paper' }`).
    fn on_paper(theme: &Theme, field: FormField) -> Div {
        div()
            .relative()
            .min_w_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(field_height()))
                    .rounded(px(theme.radius))
                    .bg(theme.palette.background_paper),
            )
            .child(field)
    }

    /// `PortField listener`: the port the forward listens on, after the address it is on.
    fn listener_field(&self, theme: &Theme) -> Div {
        let kind = self.draft.kind;
        let error = port_error(&self.draft.bind_port, self.show_errors);
        Self::on_paper(
            theme,
            FormField::input("forward-listener", &self.listener)
                .label(listener_label(kind))
                .placeholder(listener_placeholder(kind))
                .shrink(true)
                .notch(theme.palette.background_paper)
                .mono(theme.typography.body1.size)
                .start(mono(
                    LISTENER_ADDRESS,
                    code_size::BODY,
                    code_size::BODY * 1.5,
                    theme.palette.text.secondary,
                ))
                .error(error.is_some())
                .helper_opt(error),
        )
    }

    /// Where the forward leads: a host and a port. A SOCKS proxy has neither; the two
    /// fields keep their place, so the box is as tall for every kind.
    fn destination(&self, theme: &Theme, tight: bool) -> Div {
        let socks = self.draft.kind == ForwardType::Dynamic;
        let missing = self.show_errors && self.draft.target_host.trim().is_empty();
        let error = port_error(&self.draft.target_port, self.show_errors);
        let (port_width, gap) = if tight {
            (TIGHT_PORT_WIDTH, TIGHT_GAP)
        } else {
            (DESTINATION_PORT_WIDTH, DESTINATION_GAP)
        };
        let paper = theme.palette.background_paper;
        let fields = div()
            .flex()
            .items_start()
            .gap(px(gap))
            .child(
                Self::on_paper(
                    theme,
                    FormField::input("forward-destination-host", &self.host)
                        .label("Destination host")
                        .placeholder("localhost")
                        .shrink(true)
                        .notch(paper)
                        .mono(theme.typography.body1.size)
                        .disabled(socks)
                        .error(missing)
                        .helper_opt(missing.then_some(DESTINATION_HOST_ERROR)),
                )
                .flex_1(),
            )
            .child(
                Self::on_paper(
                    theme,
                    FormField::input("forward-destination-port", &self.port)
                        .label("Port")
                        .placeholder("3000")
                        .shrink(true)
                        .notch(paper)
                        .mono(theme.typography.body1.size)
                        .disabled(socks)
                        .error(error.is_some())
                        .helper_opt(error),
                )
                .w(px(port_width))
                .flex_none(),
            );
        let cell = div().relative().min_w_0();
        if socks {
            cell.child(fields.invisible()).child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .child(para(
                        SOCKS_DESTINATION,
                        body2(),
                        theme.palette.text.secondary,
                    )),
            )
        } else {
            cell.child(fields)
        }
    }

    /// The sentence under the route. The longest of the three sizes the row, so the box
    /// keeps its height from one kind to the next.
    fn summary(&self, theme: &Theme) -> Div {
        let mut row = div().grid().grid_cols(1).w_full();
        for (kind, _) in FORWARD_KINDS {
            let sentence = div().col_start(1).row_start(1).min_w_0().child(para(
                summary(kind, &self.draft, &self.server),
                body2(),
                theme.palette.text.secondary,
            ));
            row = row.child(if kind == self.draft.kind {
                sentence
            } else {
                sentence.invisible()
            });
        }
        row
    }
}

impl Render for ForwardRuleForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let width = self.width(window, cx);
        let wide = width.is_none_or(|width| width >= WIDE_ROUTE);
        let tight = width.is_some_and(|width| width <= TIGHT_FORM);
        let kind = self.draft.kind;
        let remote = kind == ForwardType::Remote;
        let socks = kind == ForwardType::Dynamic;
        let names = diagram_names(kind, &self.server);
        let near = Hop {
            from: names.app.into(),
            from_drawing: Drawing::Application,
            to: names.near.into(),
            to_drawing: machine(remote),
            port: hop_port(&self.draft.bind_port).map(Into::into),
        };
        let far = Hop {
            from: names.far.into(),
            from_drawing: machine(!remote),
            to: names.destination.into(),
            to_drawing: Drawing::Globe,
            port: if socks {
                None
            } else {
                hop_port(&self.draft.target_port).map(Into::into)
            },
        };
        let route = div()
            .w_full()
            .flex()
            .flex_col()
            .border_1()
            .border_color(theme.palette.divider)
            .rounded(px(ROUTE_RADIUS))
            .bg(theme.palette.background_default)
            .font_family(fonts::UI);
        let route = if wide {
            route
                .p(px(ROUTE_PADDING_WIDE))
                .child(route_row(&theme, near, far))
                .child(
                    div()
                        .mt(px(FIELDS_TOP))
                        .flex()
                        .items_start()
                        // Columns 1 to 5 and 7 to 12 of the twelve.
                        .child(
                            self.listener_field(&theme)
                                .w(relative(5. / 12.))
                                .flex_none(),
                        )
                        .child(div().w(relative(1. / 12.)).flex_none())
                        .child(
                            self.destination(&theme, tight)
                                .w(relative(6. / 12.))
                                .flex_none(),
                        ),
                )
        } else {
            route
                .p(px(ROUTE_PADDING))
                .child(hop_row(&theme, near))
                .child(self.listener_field(&theme).mt(px(FIELDS_TOP)))
                .child(ssh_link_row(&theme))
                .child(hop_row(&theme, far))
                .child(self.destination(&theme, tight).mt(px(FIELDS_TOP)))
        };
        div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.kinds(&theme, wide, cx))
            .child(route.child(self.summary(&theme).mt(px(SUMMARY_TOP))))
            .child(bounds_probe(&self.painted))
    }
}
