//! The "Rex / tmux" form of the "Add host" editor (`RexHostEditorContent.tsx`).
//!
//! Rex and tmux keep terminals running on a host. Neither is a host of its own: they run on
//! this computer or on a host reached over SSH, so the form asks for that host and nothing
//! else, and adding it lists its sessions in the sidebar rather than saving a host.
//!
//! The form is drawn here, in the shell every kind of host has. What it asks of the Rex
//! feature (which hosts to suggest, whether typed text names a destination, connecting and
//! listing what is there) comes through [`RexHosts`], which that feature registers with
//! [`set_rex_hosts`]. The editor offers the connection type only then.

use std::rc::Rc;

use muxus_core::js::js_trim;
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, Global, IntoElement, ParentElement, SharedString, Task, Window,
};
use muxus_ui::theme::{ActiveTheme, Status};
use muxus_ui::widgets::Alert;
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::typography::{body2, para};

use super::form::{self, AutocompleteHandlers, Suggestion};
use super::ssh::stack;
use super::{HostEditor, HostEditorEvent};
use crate::features::host_editor::widgets::shell::{
    ConnectionKind, KindHandler, SectionTab, ShellProps,
};

const HOST: &str = "rex-host";

/// A host whose Rex and tmux sessions can be listed (`EnvironmentHost`, as far as the form
/// shows it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexHostChoice {
    /// The host's key among environment hosts.
    pub key: String,
    pub label: String,
    /// What tells two hosts of one name apart, or says what the choice is.
    pub detail: Option<String>,
}

/// How adding a host ended (`addRexHost`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RexAdded {
    /// Its sessions are listed in the sidebar: the editor closes.
    pub added: bool,
    /// Why they are not, in words for the form.
    pub problem: Option<String>,
}

/// What the form asks of the Rex feature.
pub trait RexHosts {
    /// The hosts to suggest: this computer ("What Rex or tmux keeps running on this
    /// machine") and the SSH hosts of the sidebar that do not go through the system's ssh,
    /// without those whose sessions are listed already.
    fn choices(&self, cx: &App) -> Vec<RexHostChoice>;
    /// `typedRexHost`: the host a typed destination names, `None` when it is not one.
    fn typed(&self, text: &str, cx: &App) -> Option<RexHostChoice>;
    /// `addRexHost`: connect, read what is there, and list its sessions.
    fn add(&self, host: &RexHostChoice, cx: &mut App) -> Task<RexAdded>;
    /// `cancelRexConnect`: give up on a connection `add` is still waiting for.
    fn cancel(&self, key: &str, cx: &mut App);
}

struct RexHostsSlot(Rc<dyn RexHosts>);

impl Global for RexHostsSlot {}

/// Register the Rex feature's side of the form. Until then the editor does not offer
/// "Rex / tmux".
pub fn set_rex_hosts(hosts: Rc<dyn RexHosts>, cx: &mut App) {
    cx.set_global(RexHostsSlot(hosts));
}

/// Whether the editor offers "Rex / tmux".
pub fn rex_form_offered(cx: &App) -> bool {
    cx.has_global::<RexHostsSlot>()
}

fn rex_hosts(cx: &App) -> Option<Rc<dyn RexHosts>> {
    cx.try_global::<RexHostsSlot>().map(|slot| slot.0.clone())
}

/// What the form holds while it is shown; the text of its field is the editor's, kept across
/// a change of connection type.
#[derive(Default)]
pub(super) struct RexFormState {
    /// The suggestion that was picked, while the field still names it.
    picked: Option<RexHostChoice>,
    pub(super) busy: bool,
    problem: Option<String>,
    /// The key of the host a connection is waited for.
    connecting: Option<String>,
    task: Option<Task<()>>,
}

/// `problem` of the shell: typed text that names nothing.
fn typed_problem(typed: &str, chosen: bool, reported: bool) -> Option<String> {
    (!reported && !js_trim(typed).is_empty() && !chosen)
        .then(|| "This is not a host or a destination like user@host.".to_owned())
}

/// `loading` of the shell: what holds "Add" back that is not a mistake.
fn waiting_note(busy: bool, chosen: Option<&str>) -> Option<String> {
    if busy {
        return Some(format!("Connecting to {}…", chosen.unwrap_or("the host")));
    }
    chosen
        .is_none()
        .then(|| "Name the host the sessions run on.".to_owned())
}

impl HostEditor {
    /// The host the field names: the picked suggestion, a suggestion of that name, or a
    /// destination typed as for ssh.
    fn rex_chosen(&self, cx: &App) -> Option<RexHostChoice> {
        let typed = js_trim(&self.rex_host);
        if let Some(picked) = &self.rex_form.picked
            && picked.label == typed
        {
            return Some(picked.clone());
        }
        let hosts = rex_hosts(cx)?;
        hosts
            .choices(cx)
            .into_iter()
            .find(|choice| choice.label == typed)
            .or_else(|| hosts.typed(&self.rex_host, cx))
    }

    /// "Add", and Enter on a typed destination.
    fn rex_add(&mut self, cx: &mut Context<Self>) {
        if self.rex_form.busy {
            return;
        }
        let (Some(host), Some(hosts)) = (self.rex_chosen(cx), rex_hosts(cx)) else {
            return;
        };
        self.rex_form.busy = true;
        self.rex_form.problem = None;
        self.rex_form.connecting = Some(host.key.clone());
        let adding = hosts.add(&host, cx);
        let key = host.key;
        self.rex_form.task = Some(cx.spawn(async move |this, cx| {
            let result = adding.await;
            let _ = this.update(cx, |this, cx| {
                // Gone in the meantime: nothing left to show the result in.
                if this.rex_form.connecting.as_deref() != Some(key.as_str()) {
                    return;
                }
                this.rex_form.connecting = None;
                this.rex_form.busy = false;
                if result.added {
                    cx.emit(HostEditorEvent::Close);
                } else if let Some(problem) = result.problem {
                    this.rex_form.problem = Some(problem);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The form goes away (another connection type, or the editor closes): give up on a
    /// connection it is still waiting for.
    pub(super) fn rex_leave(&mut self, cx: &mut App) {
        let state = std::mem::take(&mut self.rex_form);
        if let (Some(key), Some(hosts)) = (state.connecting, rex_hosts(cx)) {
            hosts.cancel(&key, cx);
        }
    }

    /// The form's one section: what Rex and tmux are, and the host field.
    pub(super) fn rex_content(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let choices = rex_hosts(cx).map_or_else(Vec::new, |hosts| hosts.choices(cx));
        let suggestions = choices
            .iter()
            .map(|choice| {
                let suggestion = Suggestion::new(choice.key.clone(), choice.label.clone());
                match &choice.detail {
                    Some(detail) => suggestion.detail(detail.clone()),
                    None => suggestion,
                }
            })
            .collect();
        let busy = self.rex_form.busy;
        let field = form::autocomplete(
            self,
            HOST,
            self.rex_host.clone(),
            suggestions,
            move |input| {
                FormField::input("rex-host-field", &input)
                    .label("Host")
                    .required(true)
                    .disabled(busy)
                    .placeholder("This computer, a host, or user@host")
                    .helper("This computer, an SSH host of the sidebar, or a destination typed as for ssh. A host that needs its own key, port or jump host is added as an SSH host first.")
            },
            AutocompleteHandlers {
                on_input: Rc::new(|this: &mut HostEditor, text, cx| {
                    this.rex_host = text;
                    this.rex_form.problem = None;
                    cx.notify();
                    None
                }),
                on_pick: Rc::new(move |this: &mut HostEditor, key, window, cx| {
                    let Some(choice) = choices.iter().find(|choice| choice.key == key) else {
                        return;
                    };
                    this.inputs.set(HOST, &choice.label, window, cx);
                    this.rex_host = choice.label.clone();
                    this.rex_form.picked = Some(choice.clone());
                    this.rex_form.problem = None;
                    cx.notify();
                }),
                // Enter on a suggestion picks it; Enter on a typed destination adds it.
                on_enter: Some(Rc::new(|this: &mut HostEditor, _, cx| this.rex_add(cx))),
            },
            window,
            cx,
        );
        // The form has nothing else to fill in.
        if let Some(input) = self.inputs.existing(HOST) {
            self.focus_new_name(&input, window, cx);
        }
        let mut col = stack(2.)
            .child(para(
                "Rex and tmux keep terminals running on a host, whether or not anything is connected to it. Name the host, and its sessions are listed in the sidebar and open from there like local ones.",
                body2(),
                theme.palette.text.secondary,
            ))
            .child(field);
        if let Some(problem) = &self.rex_form.problem {
            col = col.child(Alert::new(Status::Warning, problem.clone()));
        }
        col.into_any_element()
    }

    /// The shell of the form: one section, "Add" and no "Save & connect".
    pub(super) fn rex_shell_props(
        &self,
        props: &mut ShellProps,
        on_kind: KindHandler,
        cx: &mut Context<Self>,
    ) {
        let chosen = self.rex_chosen(cx);
        let add = cx.entity().downgrade();
        props.title = "Add host".into();
        props.storage = "Sessions stay on their host; Muxus lists them in the sidebar".into();
        props.kind = Some(ConnectionKind::Rex);
        props.on_kind = Some(on_kind);
        props.sections = vec![SectionTab::new(
            "general",
            "General",
            "TerminalOutlined",
            None,
        )];
        props.section = SharedString::from("general");
        props.on_section = Rc::new(|_, _, _| {});
        props.problem = typed_problem(
            &self.rex_host,
            chosen.is_some(),
            self.rex_form.problem.is_some(),
        );
        props.loading = waiting_note(
            self.rex_form.busy,
            chosen.as_ref().map(|host| host.label.as_str()),
        );
        props.busy = self.rex_form.busy;
        props.on_delete = None;
        props.on_save = Rc::new(move |_, _, cx: &mut App| {
            let _ = add.update(cx, |this, cx| this.rex_add(cx));
        });
        props.save_label = "Add".into();
        props.connect_action = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_holds_adding_back() {
        // Nothing typed yet: a note, not a mistake.
        assert_eq!(typed_problem("", false, false), None);
        assert_eq!(
            waiting_note(false, None).as_deref(),
            Some("Name the host the sessions run on.")
        );
        // Text that names nothing.
        assert_eq!(
            typed_problem("not a host", false, false).as_deref(),
            Some("This is not a host or a destination like user@host.")
        );
        // A problem the connection reported is shown in the form instead.
        assert_eq!(typed_problem("not a host", false, true), None);
        // A host: nothing holds it back until it connects.
        assert_eq!(typed_problem("web-01", true, false), None);
        assert_eq!(waiting_note(false, Some("web-01")), None);
        assert_eq!(
            waiting_note(true, Some("web-01")).as_deref(),
            Some("Connecting to web-01…")
        );
        assert_eq!(
            waiting_note(true, None).as_deref(),
            Some("Connecting to the host…")
        );
    }
}
