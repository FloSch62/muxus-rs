//! The tunnel editor (`client/src/components/TunnelEditorDialog.tsx`): a forward that is
//! kept, with the SSH connection it runs over. That is either a host of the SSH
//! configuration (or an address typed in its place) or settings of the tunnel's own,
//! which the host editor's sign-in and route sections edit.
//!
//! Save and "Save & start" say what is missing instead of being greyed out, a key file
//! or jump host typed but not added keeps the tunnel from being saved without it, and
//! closing the editor asks first when something would be lost.

use std::rc::Rc;

use muxus_core::api::{SshHostEntry, SshKeysResponse, TunnelRecord};
use muxus_core::js::js_trim;
use muxus_session::Backend;
use muxus_ui::gpui_kit::prelude::*;
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent,
    SharedString, Subscription, Task, Transformation, Window, div, percentage, px, relative,
};
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme, fonts};
use muxus_ui::widgets::dialog::CloseHandler;
use muxus_ui::widgets::focus::{TabStop, ripple};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::tooltip::Tooltip;
use muxus_ui::widgets::typography::{
    VariantExt, body2, caption, mono, para, subtitle2, text, weight,
};
use muxus_ui::widgets::{Button, IconButton, Switch};

use super::dialog::{ForwardDialogParts, forward_dialog, save_action, start_action};
use super::rule::{digits_only, port_error};
use super::rule_form::{ForwardRuleForm, ForwardRuleFormEvent};
use super::tunnel_draft::{
    ConnectionMode, TunnelDraft, TunnelEditorState, auth_summary, host_summary, jump_summary,
    tunnel_draft_changed, words,
};
use crate::features::host_editor::logic::draft::HostDraft;
use crate::features::host_editor::services::{self, EditorData};
use crate::features::host_editor::view::form::{self, AutocompleteHandlers, Form, Suggestion};
use crate::features::host_editor::view::ssh_access::{
    SshForm, SshPending, auth_section, route_section,
};
use crate::features::host_editor::widgets::inputs::{InputCache, Menus};
use crate::features::launcher::kit::show_error_toast;
use crate::features::sftp::dialogs::{ConfirmOptions, DialogQueue};
use crate::hosts::system_openssh::{SYSTEM_OPENSSH_UNAVAILABLE, alias_uses_system_open_ssh};

/// `Stack spacing={2.5}` between the parts of the editor.
const PARTS_GAP: f32 = 20.;
/// The name and the host side by side: `2fr 3fr`, `gap: 2`; below 600 px of window one
/// under the other.
const TOP_GAP: f32 = 16.;
const NARROW_WINDOW: f32 = 600.;
/// `fieldLabel`: `height: 24, lineHeight: '24px', mb: 0.75`.
const FIELD_LABEL_HEIGHT: f32 = 24.;
const FIELD_LABEL_BOTTOM: f32 = 6.;
/// What stands small under or beside a label (`fontSize: 12`), and a host's address in
/// it (`fontSize: 11.5`).
const NOTE_SIZE: f32 = 12.;
const NOTE_LINE: f32 = 18.;
const ADDRESS_SIZE: f32 = 11.5;
/// `mt: 0.75` over the line under the host.
const NOTE_TOP: f32 = 6.;
/// The settings of a connection of the tunnel's own: `spacing={1.5}`, the user beside a
/// port of `100px`.
const CUSTOM_GAP: f32 = 12.;
const SSH_PORT_WIDTH: f32 = 100.;
/// `ProfileAccordion`: `minHeight: 44`, its words `my: 0.75` and 8px apart, 16px at the
/// sides; what it holds 4px under the summary and 16px from the other edges.
const ACCORDION_HEIGHT: f32 = 44.;
const ACCORDION_PADDING: f32 = 16.;
const ACCORDION_WORDS_GAP: f32 = 8.;
const ACCORDION_WORDS_MARGIN: f32 = 6.;
const ACCORDION_CONTENT_TOP: f32 = 4.;
/// The switches: `rowGap: 1, columnGap: 4`, each `gap: 0.75` from its words; the note
/// `mt: 1` under them.
const SWITCH_ROW_GAP: f32 = 8.;
const SWITCH_COLUMN_GAP: f32 = 32.;
const SWITCH_WORDS_GAP: f32 = 6.;
const UNATTENDED_NOTE_TOP: f32 = 8.;
/// `maxLength: 200` of the name.
const NAME_LENGTH: usize = 200;

const NAME_INPUT: &str = "tunnel-name";
const HOST_INPUT: &str = "tunnel-host";
const HOST_LIST: &str = "tunnel-host-list";
const HOSTNAME_INPUT: &str = "tunnel-custom-host";
const USER_INPUT: &str = "tunnel-custom-user";
const SSH_PORT_INPUT: &str = "tunnel-custom-port";

/// What the editor tells the one who opened it.
#[derive(Debug, Clone, PartialEq)]
pub enum TunnelEditorEvent {
    /// Closed without saving.
    Close,
    /// Saved, which closes it too; `start` asks to start the tunnel, or to start it again.
    Saved {
        record: Box<TunnelRecord>,
        start: bool,
    },
}

/// `TunnelEditorDialog`.
pub struct TunnelEditorDialog {
    backend: Backend,
    /// The tunnel being edited; `None` for a new one.
    editing: Option<TunnelRecord>,
    draft: TunnelDraft,
    /// The draft as the editor opened with it: what closing would lose is told from it.
    opened: TunnelDraft,
    form: Entity<ForwardRuleForm>,
    data: EditorData,
    keys: Option<SshKeysResponse>,
    pending: SshPending,
    auth_open: bool,
    jumps_open: bool,
    saving: bool,
    inputs: InputCache,
    menus: Menus,
    dialogs: DialogQueue,
    focus: FocusHandle,
    auth_focus: FocusHandle,
    jumps_focus: FocusHandle,
    _form: Subscription,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<TunnelEditorEvent> for TunnelEditorDialog {}

impl Focusable for TunnelEditorDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Form for TunnelEditorDialog {
    fn inputs(&mut self) -> &mut InputCache {
        &mut self.inputs
    }

    fn menus(&mut self) -> &mut Menus {
        &mut self.menus
    }
}

impl SshForm for TunnelEditorDialog {
    fn ssh_draft(&self) -> &HostDraft {
        &self.draft.custom
    }

    fn ssh_draft_mut(&mut self) -> &mut HostDraft {
        &mut self.draft.custom
    }

    fn ssh_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    fn ssh_keys(&self) -> Option<&SshKeysResponse> {
        self.keys.as_ref()
    }

    fn ssh_data(&self) -> &EditorData {
        &self.data
    }

    fn self_profile_id(&self) -> Option<String> {
        None
    }

    fn pending(&mut self) -> &mut SshPending {
        &mut self.pending
    }

    /// A tunnel stores jump hosts only.
    fn tunnel_route(&self) -> bool {
        true
    }
}

/// Open the editor on a new tunnel (for a host, if `state` names one) or on a saved one.
pub fn open_tunnel_editor(
    window: &mut Window,
    cx: &mut App,
    backend: Backend,
    state: TunnelEditorState,
) -> Entity<TunnelEditorDialog> {
    cx.new(|cx| TunnelEditorDialog::new(backend, state, window, cx))
}

impl TunnelEditorDialog {
    pub fn new(
        backend: Backend,
        state: TunnelEditorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = TunnelDraft::new(&state);
        let (rule, server) = (draft.rule.clone(), draft.server().to_owned());
        let form = cx.new(|cx| ForwardRuleForm::new(rule, server, window, cx));
        let subscription = cx.subscribe(&form, |this, form, event: &ForwardRuleFormEvent, cx| {
            if *event == ForwardRuleFormEvent::Changed {
                this.draft.rule = form.read(cx).draft().clone();
                cx.notify();
            }
        });
        let focus = cx.focus_handle();
        let mut editor = Self {
            backend: backend.clone(),
            editing: state.tunnel,
            opened: draft.clone(),
            draft,
            form,
            data: EditorData::default(),
            keys: None,
            pending: SshPending::default(),
            auth_open: false,
            jumps_open: false,
            saving: false,
            inputs: InputCache::default(),
            menus: Menus::default(),
            dialogs: DialogQueue::new(),
            focus: focus.clone(),
            auth_focus: cx.focus_handle().tab_stop(true),
            jumps_focus: cx.focus_handle().tab_stop(true),
            _form: subscription,
            _tasks: Vec::new(),
        };
        // A new tunnel is filled in from the top.
        if editor.editing.is_none() {
            let name = editor.name_input(window, cx);
            name.update(cx, |state, cx| state.focus(window, cx));
        } else {
            window.focus(&focus, cx);
        }
        let task = cx.spawn(async move |this, cx| {
            let data = services::load_editor_data(&backend).await;
            let keys = backend.ssh_keys(None).await.ok();
            let _ = this.update(cx, |this, cx| {
                this.data = data;
                this.keys = keys;
                cx.notify();
            });
        });
        editor._tasks.push(task);
        editor
    }

    pub fn draft(&self) -> &TunnelDraft {
        &self.draft
    }

    /// The rule form inside the editor.
    pub fn form(&self) -> &Entity<ForwardRuleForm> {
        &self.form
    }

    pub fn saving(&self) -> bool {
        self.saving
    }

    /// Whether closing would lose something (`tunnelDraftChanged(draft, opened)`).
    pub fn changed(&mut self) -> bool {
        self.sync_pending();
        tunnel_draft_changed(&self.draft, &self.opened)
    }

    /// Put another connection in the draft, as typing it does (tests and the scenes).
    pub fn set_connection(
        &mut self,
        mode: ConnectionMode,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.draft.mode = mode;
        match mode {
            ConnectionMode::Host => {
                self.draft.host_target = target.to_owned();
                self.inputs.set(HOST_INPUT, target, window, cx);
            }
            ConnectionMode::Custom => {
                self.draft.custom.alias_text = target.to_owned();
                self.inputs.set(HOSTNAME_INPUT, target, window, cx);
            }
        }
        self.connection_changed(cx);
    }

    /// Open the two folds of a connection of the tunnel's own (the scenes).
    pub fn unfold(&mut self, cx: &mut Context<Self>) {
        self.auth_open = true;
        self.jumps_open = true;
        cx.notify();
    }

    fn hosts(&self) -> &[SshHostEntry] {
        self.data
            .ssh_config
            .as_ref()
            .map_or(&[], |config| config.hosts.as_slice())
    }

    /// `hostNeedsSystemOpenSsh`: the chosen host connects with the computer's `ssh`.
    fn host_needs_system_openssh(&self) -> bool {
        alias_uses_system_open_ssh(js_trim(&self.draft.host_target), self.hosts())
    }

    /// What the sign-in and route sections hold typed but not added.
    fn sync_pending(&mut self) {
        if self.draft.pending_key != self.pending.key {
            self.draft.pending_key = self.pending.key.clone();
        }
        if self.draft.pending_jump != self.pending.hop {
            self.draft.pending_jump = self.pending.hop.clone();
        }
    }

    /// The server changed: the diagram names it.
    fn connection_changed(&mut self, cx: &mut Context<Self>) {
        let server = self.draft.server().to_owned();
        self.form.update(cx, |form, cx| form.set_server(server, cx));
        cx.notify();
    }

    fn name_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<muxus_ui::gpui_kit::base::input::InputState> {
        let initial = self.draft.name.clone();
        form::text_input(self, NAME_INPUT, window, cx, initial, |this, value, cx| {
            let kept: String = value.chars().take(NAME_LENGTH).collect();
            let fix = (kept != value).then(|| kept.clone());
            this.draft.name = kept;
            cx.notify();
            fix
        })
    }

    /// `submit(start)`: save, or say what is missing.
    pub fn submit(&mut self, start: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.sync_pending();
        let rule = self.form.read(cx).rule();
        let connection_ok = self.draft.connection_ok(self.host_needs_system_openssh());
        let Some(rule) = rule.filter(|_| connection_ok) else {
            self.report_errors(window, cx);
            return;
        };
        self.saving = true;
        let backend = self.backend.clone();
        let input = self.draft.input(
            self.editing.as_ref().map(|tunnel| tunnel.id.as_str()),
            &rule,
        );
        let task = cx.spawn(async move |this, cx| {
            let result = backend.save_tunnel(input).await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(record) => cx.emit(TunnelEditorEvent::Saved {
                        record: Box::new(record),
                        start,
                    }),
                    Err(error) => show_error_toast(error.message, cx),
                }
                cx.notify();
            });
        });
        self._tasks.push(task);
        cx.notify();
    }

    /// `reportErrors`: show what is missing and go to the first of it, top to bottom.
    fn report_errors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.form.update(cx, |form, cx| form.show_errors(cx));
        cx.notify();
        let draft = &self.draft;
        let input = match draft.mode {
            ConnectionMode::Host => (js_trim(&draft.host_target).is_empty()
                || self.host_needs_system_openssh())
            .then_some(HOST_INPUT),
            ConnectionMode::Custom => {
                if js_trim(&draft.custom.alias_text).is_empty() || draft.invalid_hostname() {
                    Some(HOSTNAME_INPUT)
                } else if port_error(&draft.custom.port, false).is_some() {
                    Some(SSH_PORT_INPUT)
                } else if draft.key_problem().is_some() {
                    window.focus(&self.auth_focus, cx);
                    return;
                } else if draft.jump_problem().is_some() {
                    window.focus(&self.jumps_focus, cx);
                    return;
                } else {
                    None
                }
            }
        };
        match input.and_then(|key| self.inputs.existing(key)) {
            Some(input) => input.update(cx, |state, cx| state.focus(window, cx)),
            None if input.is_some() => {}
            None => {
                self.form
                    .update(cx, |form, cx| form.focus_invalid(window, cx));
            }
        }
    }

    /// Cancel, the close button, Escape and a press beside the paper: ask before what
    /// was typed is thrown away.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if !self.changed() {
            cx.emit(TunnelEditorEvent::Close);
            return;
        }
        let answer = self.dialogs.confirm(
            ConfirmOptions {
                title: words::DISCARD_TITLE.into(),
                description: Some(words::DISCARD_DESCRIPTION.into()),
                confirm_label: words::DISCARD_CONFIRM.into(),
                destructive: true,
                ..ConfirmOptions::default()
            },
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            if answer.await.confirmed {
                let _ = this.update(cx, |_, cx| cx.emit(TunnelEditorEvent::Close));
            }
        })
        .detach();
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            cx.stop_propagation();
            if self.menus.open.is_some() {
                self.menus.close();
                cx.notify();
            } else {
                self.cancel(window, cx);
            }
        }
    }

    /// The label over a field of the first row (`fieldLabel`).
    fn field_label(theme: &Theme) -> Div {
        div()
            .flex()
            .items_center()
            .h(px(FIELD_LABEL_HEIGHT))
            .mb(px(FIELD_LABEL_BOTTOM))
            .text_color(theme.palette.text.primary)
    }

    /// The tunnel's name: a label over the field, since it may stay empty.
    fn name_part(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let name = self.name_input(window, cx);
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                Self::field_label(theme)
                    .child(text(words::NAME_LABEL, subtitle2(), p.text.primary).no_truncate())
                    .child(
                        label(words::NAME_OPTIONAL)
                            .size(NOTE_SIZE)
                            .line_height(FIELD_LABEL_HEIGHT)
                            .color(p.text.secondary)
                            .no_truncate(),
                    ),
            )
            .child(
                FormField::input("tunnel-name-field", &name).placeholder(words::NAME_PLACEHOLDER),
            )
    }

    /// Where the tunnel connects: a host of the SSH configuration, or a hostname with
    /// settings of its own.
    fn host_part(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let mode = self.draft.mode;
        let show_errors = self.form.read(cx).shows_errors();
        let entity = cx.entity().downgrade();
        let (to_other, to_other_icon, title) = match mode {
            ConnectionMode::Host => (words::TO_CUSTOM, "TuneOutlined", words::HOST_LABEL),
            ConnectionMode::Custom => (words::TO_HOST, "DnsOutlined", words::HOSTNAME_LABEL),
        };
        let switch_mode = entity.clone();
        let mut part = div().flex().flex_col().min_w_0().child(
            Self::field_label(theme)
                .justify_between()
                .child(text(title, subtitle2(), p.text.primary).no_truncate())
                .child(
                    div().mr(px(-4.)).child(
                        Button::new("tunnel-connection-mode", to_other)
                            .start_icon(to_other_icon)
                            .start_icon_style(18., 4.)
                            .font_size(NOTE_SIZE)
                            .on_click(move |_, _, cx| {
                                let _ = switch_mode.update(cx, |this, cx| {
                                    this.draft.mode = match this.draft.mode {
                                        ConnectionMode::Host => ConnectionMode::Custom,
                                        ConnectionMode::Custom => ConnectionMode::Host,
                                    };
                                    this.menus.close();
                                    this.connection_changed(cx);
                                });
                            }),
                    ),
                ),
        );
        match mode {
            ConnectionMode::Host => {
                let hosts = self.hosts().to_vec();
                // A tunnel dials with the built-in client: a host that connects with the
                // computer's `ssh` is listed but cannot be chosen.
                let aliases: Vec<Suggestion> = hosts
                    .iter()
                    .flat_map(|host| host.aliases.iter())
                    .map(|alias| {
                        Suggestion::new(alias.clone(), alias.clone())
                            .disabled(alias_uses_system_open_ssh(alias, &hosts))
                    })
                    .collect();
                let target = self.draft.host_target.clone();
                let needs_system = self.host_needs_system_openssh();
                let missing = show_errors && js_trim(&target).is_empty();
                let helper = if needs_system {
                    Some(format!(
                        "{SYSTEM_OPENSSH_UNAVAILABLE}{}",
                        words::SYSTEM_OPENSSH_HINT
                    ))
                } else if missing {
                    Some(words::HOST_MISSING.to_owned())
                } else {
                    None
                };
                let open = self.menus.is_open(HOST_LIST);
                let toggle = entity.clone();
                part = part.child(form::autocomplete(
                    self,
                    HOST_INPUT,
                    target.clone(),
                    aliases,
                    |input| {
                        FormField::input("tunnel-host-field", &input)
                            .placeholder(words::HOST_PLACEHOLDER)
                            .error(needs_system || missing)
                            .helper_opt(helper)
                            // `forcePopupIcon`: the arrow that opens the list.
                            .end(
                                IconButton::new("tunnel-host-popup", "ArrowDropDown")
                                    .icon_size(24.)
                                    .padding(2.)
                                    .skip_tab()
                                    .turned(open)
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        let _ = toggle.update(cx, |this, cx| {
                                            if this.menus.is_open(HOST_LIST) {
                                                this.menus.close();
                                            } else {
                                                this.menus.open(HOST_LIST);
                                                if let Some(input) =
                                                    this.inputs.existing(HOST_INPUT)
                                                {
                                                    input.update(cx, |state, cx| {
                                                        state.focus(window, cx)
                                                    });
                                                }
                                            }
                                            cx.notify();
                                        });
                                    }),
                            )
                            .end_edge()
                    },
                    AutocompleteHandlers {
                        on_input: Rc::new(|this: &mut Self, value, cx| {
                            this.draft.host_target = value;
                            this.connection_changed(cx);
                            None
                        }),
                        on_pick: Rc::new(|this: &mut Self, alias, window, cx| {
                            this.inputs.set(HOST_INPUT, &alias, window, cx);
                            this.draft.host_target = alias;
                            this.connection_changed(cx);
                        }),
                        on_enter: None,
                    },
                    window,
                    cx,
                ));
                if !missing && !needs_system {
                    let chosen = js_trim(&target);
                    let selected = hosts
                        .iter()
                        .find(|host| host.aliases.iter().any(|alias| alias == chosen));
                    part = part.child(match selected {
                        Some(host) => {
                            let summary = host_summary(host);
                            div()
                                .id("tunnel-host-summary")
                                .mt(px(NOTE_TOP))
                                .flex()
                                .flex_wrap()
                                .items_baseline()
                                .child(
                                    mono(
                                        summary.address,
                                        ADDRESS_SIZE,
                                        NOTE_LINE,
                                        p.text.secondary,
                                    )
                                    .no_truncate(),
                                )
                                .child(
                                    label(summary.rest)
                                        .size(NOTE_SIZE)
                                        .line_height(NOTE_LINE)
                                        .color(p.text.secondary)
                                        .no_truncate(),
                                )
                                .tooltip(Tooltip::text(words::HOST_LINKED))
                                .into_any_element()
                        }
                        None => div()
                            .mt(px(NOTE_TOP))
                            .child(
                                label(words::HOST_UNLISTED)
                                    .size(NOTE_SIZE)
                                    .line_height(NOTE_LINE)
                                    .color(p.text.secondary),
                            )
                            .into_any_element(),
                    });
                }
            }
            ConnectionMode::Custom => {
                let hostname = form::text_input(
                    self,
                    HOSTNAME_INPUT,
                    window,
                    cx,
                    self.draft.custom.alias_text.clone(),
                    |this, value, cx| {
                        this.draft.custom.alias_text = value;
                        this.connection_changed(cx);
                        None
                    },
                );
                let invalid = self.draft.invalid_hostname();
                let missing = show_errors && js_trim(&self.draft.custom.alias_text).is_empty();
                part = part.child(
                    FormField::input("tunnel-hostname-field", &hostname)
                        .placeholder(words::HOSTNAME_PLACEHOLDER)
                        .error(missing || invalid)
                        .helper_opt(if invalid {
                            Some(words::HOSTNAME_SPACES)
                        } else if missing {
                            Some(words::HOSTNAME_MISSING)
                        } else {
                            None
                        }),
                );
            }
        }
        part
    }

    /// `ProfileAccordion`: a fold with what it holds said beside its title, in the error
    /// colour while that keeps the tunnel from being saved.
    #[allow(clippy::too_many_arguments)]
    fn accordion(
        &self,
        theme: &Theme,
        id: &'static str,
        glyph: &'static str,
        title: &'static str,
        summary: String,
        invalid: bool,
        open: bool,
        focus: &FocusHandle,
        toggle: impl Fn(&mut Self) + 'static,
        content: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let mut panel = div()
            .flex()
            .flex_col()
            .rounded(px(theme.radius))
            .border_1()
            .border_color(p.divider)
            .overflow_hidden()
            .child(
                div()
                    .id(id)
                    .track_focus(focus)
                    .flex()
                    .items_center()
                    .min_h(px(ACCORDION_HEIGHT))
                    .px(px(ACCORDION_PADDING))
                    .cursor_pointer()
                    .tab_stop_with_ripple(ripple(p.text.primary, None), false)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        toggle(this);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(ACCORDION_WORDS_GAP))
                            .my(px(ACCORDION_WORDS_MARGIN))
                            .child(icon(glyph, SMALL, p.text.secondary))
                            .child(
                                text(title, body2().weight(weight::SEMIBOLD), p.text.primary)
                                    .no_truncate(),
                            )
                            .child(text(
                                format!("· {summary}"),
                                caption(),
                                if invalid {
                                    p.error.main
                                } else {
                                    p.text.secondary
                                },
                            )),
                    )
                    .child(
                        icon("ExpandMore", 24. * 13. / 14., p.action.active).with_transformation(
                            Transformation::rotate(percentage(if open { 0.5 } else { 0. })),
                        ),
                    ),
            );
        if let Some(content) = content {
            panel = panel.child(
                div()
                    .px(px(ACCORDION_PADDING))
                    .pt(px(ACCORDION_CONTENT_TOP))
                    .pb(px(ACCORDION_PADDING))
                    .child(content),
            );
        }
        panel
    }

    /// The settings of a connection of the tunnel's own: who signs in, on which port, how,
    /// and through which jump hosts.
    fn custom_part(&mut self, theme: &Theme, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let user = form::text_input(
            self,
            USER_INPUT,
            window,
            cx,
            self.draft.custom.user.clone(),
            |this, value, cx| {
                this.draft.custom.user = value;
                cx.notify();
                None
            },
        );
        let port = form::text_input(
            self,
            SSH_PORT_INPUT,
            window,
            cx,
            self.draft.custom.port.clone(),
            |this, value, cx| {
                let digits = digits_only(&value);
                let fix = (digits != value).then(|| digits.clone());
                this.draft.custom.port = digits;
                cx.notify();
                fix
            },
        );
        let port_problem = port_error(&self.draft.custom.port, false);
        let auth_content = self.auth_open.then(|| {
            div()
                .flex()
                .flex_col()
                .child(auth_section(self, window, cx))
                .child(div().mt(Theme::spacing(1.5)).child(para(
                    words::AUTHENTICATION_NOTE,
                    caption(),
                    p.text.secondary,
                )))
                .into_any_element()
        });
        let jumps_content = self.jumps_open.then(|| route_section(self, window, cx));
        // The sections above may have taken what was typed into them.
        self.sync_pending();
        let key_problem = self.draft.key_problem();
        let jump_problem = self.draft.jump_problem();
        let (auth_focus, jumps_focus) = (self.auth_focus.clone(), self.jumps_focus.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(CUSTOM_GAP))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(CUSTOM_GAP))
                    .child(
                        div().flex_1().min_w_0().child(
                            FormField::input("tunnel-user-field", &user)
                                .label(words::USER_LABEL)
                                .placeholder(words::USER_PLACEHOLDER)
                                .shrink(true),
                        ),
                    )
                    .child(
                        div().w(px(SSH_PORT_WIDTH)).flex_none().child(
                            FormField::input("tunnel-ssh-port-field", &port)
                                .label(words::PORT_LABEL)
                                .placeholder(words::PORT_PLACEHOLDER)
                                .shrink(true)
                                .mono(theme.typography.body1.size)
                                .error(port_problem.is_some())
                                .helper_opt(port_problem),
                        ),
                    ),
            )
            .child(self.accordion(
                theme,
                "tunnel-authentication",
                "KeyOutlined",
                words::AUTHENTICATION,
                key_problem.map_or_else(|| auth_summary(&self.draft.custom), str::to_owned),
                key_problem.is_some(),
                self.auth_open,
                &auth_focus,
                |this| this.auth_open = !this.auth_open,
                auth_content,
                cx,
            ))
            .child(self.accordion(
                theme,
                "tunnel-jump-hosts",
                "AltRouteOutlined",
                words::JUMP_HOSTS,
                jump_problem.map_or_else(|| jump_summary(&self.draft.custom), str::to_owned),
                jump_problem.is_some(),
                self.jumps_open,
                &jumps_focus,
                |this| this.jumps_open = !this.jumps_open,
                jumps_content,
                cx,
            ))
    }

    /// The two switches, and under them what they cannot do, once one is on.
    fn switches(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        let switch = |id: &'static str,
                      on: bool,
                      words: &'static str,
                      flip: fn(&mut Self),
                      cx: &mut Context<Self>| {
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(SWITCH_WORDS_GAP))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    flip(this);
                    cx.notify();
                }))
                .child(Switch::new(SharedString::from(format!("{id}-control")), on).small())
                .child(text(words, body2(), p.text.primary).no_truncate())
        };
        let mut part = div().flex().flex_col().child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(SWITCH_COLUMN_GAP))
                .gap_y(px(SWITCH_ROW_GAP))
                .child(switch(
                    "tunnel-auto-start",
                    self.draft.auto_start,
                    words::AUTO_START,
                    |this| this.draft.auto_start = !this.draft.auto_start,
                    cx,
                ))
                .child(switch(
                    "tunnel-auto-reconnect",
                    self.draft.auto_reconnect,
                    words::AUTO_RECONNECT,
                    |this| this.draft.auto_reconnect = !this.draft.auto_reconnect,
                    cx,
                )),
        );
        if self.draft.auto_start || self.draft.auto_reconnect {
            part = part.child(div().mt(px(UNATTENDED_NOTE_TOP)).child(para(
                words::UNATTENDED_NOTE,
                body2(),
                p.text.secondary,
            )));
        }
        part
    }
}

/// A share of a row: `minmax(0, <parts>fr)`.
fn share(mut element: Div, parts: f32) -> Div {
    let style = element.style();
    style.flex_grow = Some(parts);
    style.flex_shrink = Some(1.);
    style.flex_basis = Some(relative(0.).into());
    element.min_w_0()
}

impl Render for TunnelEditorDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        self.sync_pending();
        let narrow = muxus_ui::zoom::unzoom(window.viewport_size().width) < NARROW_WINDOW;
        let name = self.name_part(&theme, window, cx);
        let host = self.host_part(&theme, window, cx);
        let top = if narrow {
            div()
                .flex()
                .flex_col()
                .gap(px(TOP_GAP))
                .child(name)
                .child(host)
        } else {
            div()
                .flex()
                .items_start()
                .gap(px(TOP_GAP))
                .child(share(name, 2.))
                .child(share(host, 3.))
        };
        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(PARTS_GAP))
            .font_family(fonts::UI)
            .child(top);
        if self.draft.mode == ConnectionMode::Custom {
            content = content.child(self.custom_part(&theme, window, cx));
        }
        content = content
            .child(self.form.clone())
            .child(self.switches(&theme, cx));

        let entity = cx.entity().downgrade();
        let (save, start) = (entity.clone(), entity.clone());
        let close: CloseHandler = Rc::new(move |window: &mut Window, cx: &mut App| {
            let _ = entity.update(cx, |this, cx| this.cancel(window, cx));
        });
        let parts = ForwardDialogParts {
            title: if self.editing.is_some() {
                words::EDIT_TITLE
            } else {
                words::ADD_TITLE
            }
            .into(),
            description: words::DESCRIPTION.into(),
            content: content.into_any_element(),
            actions: vec![
                save_action(
                    &theme,
                    "tunnel-save",
                    words::SAVE,
                    self.saving,
                    move |_, window, cx| {
                        let _ = save.update(cx, |this, cx| this.submit(false, window, cx));
                    },
                ),
                start_action(
                    &theme,
                    "tunnel-save-start",
                    if self.editing.is_some() {
                        words::SAVE_AND_RESTART
                    } else {
                        words::SAVE_AND_START
                    },
                    "PlayArrowRounded",
                    self.saving,
                    move |_, window, cx| {
                        let _ = start.update(cx, |this, cx| this.submit(true, window, cx));
                    },
                ),
            ],
        };
        let dialogs = self
            .dialogs
            .render(|this: &mut Self| &mut this.dialogs, window, cx);
        div()
            .id("tunnel-editor")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(forward_dialog(&theme, window, parts, close))
            .children(dialogs)
    }
}
