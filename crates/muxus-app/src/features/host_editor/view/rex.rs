//! Where the "Rex / tmux" form of the "Add host" editor is mounted
//! (`RexHostEditorContent.tsx`).
//!
//! Rex and tmux keep terminals running on a host; adding one lists its sessions in the
//! sidebar rather than saving a host. The form that names the host, connects to it and
//! lists what is there belongs to the Rex feature, which registers how it is built with
//! [`set_rex_form`]. The editor offers the "Rex / tmux" connection type only then, hands the
//! form what it keeps across a change of connection type ([`RexFormProps`]) and shows the
//! view the builder returns as the dialog's paper: the form draws itself with
//! [`editor_shell`](crate::features::host_editor::widgets::shell::editor_shell), giving it
//! `kind: Some(ConnectionKind::Rex)`, `on_kind` and `rex_offered: true`.

use std::rc::Rc;

use muxus_ui::gpui_kit::{AnyView, App, Global, Window};

use crate::features::host_editor::widgets::shell::{Action, KindHandler};

/// Called with what is in the form's host field.
pub type TypedHandler = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// What the editor hands the Rex / tmux form.
#[derive(Clone)]
pub struct RexFormProps {
    /// What is in the host field; kept by the editor across a change of connection type.
    /// A new entry starts with what was typed into the search box, if anything.
    pub typed: String,
    /// The host field changed.
    pub on_typed: TypedHandler,
    /// The connection-type tabs: another type was picked.
    pub on_kind: KindHandler,
    /// Cancel: the editor asks before it discards what was typed.
    pub on_cancel: Action,
    /// The host's sessions are listed: the editor closes.
    pub on_added: Action,
}

/// Builds the form's view.
pub type RexFormBuilder = Rc<dyn Fn(RexFormProps, &mut Window, &mut App) -> AnyView>;

struct RexFormSlot(RexFormBuilder);

impl Global for RexFormSlot {}

/// Register how the Rex / tmux form is built. Until then the editor does not offer the type.
pub fn set_rex_form(builder: RexFormBuilder, cx: &mut App) {
    cx.set_global(RexFormSlot(builder));
}

/// Whether the editor offers "Rex / tmux".
pub fn rex_form_offered(cx: &App) -> bool {
    cx.has_global::<RexFormSlot>()
}

/// The form for `props`, when one is registered.
pub(super) fn build_rex_form(
    props: RexFormProps,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyView> {
    let builder = cx.try_global::<RexFormSlot>()?.0.clone();
    Some(builder(props, window, cx))
}
