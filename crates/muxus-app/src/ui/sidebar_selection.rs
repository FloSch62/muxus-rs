//! `components/sidebar/SelectionBar.tsx`: pinned under the host tree while hosts
//! are selected: how many, the actions that apply to all of them, and the way
//! out. One host opens its own editor; several open the bulk editor.

use muxus_app::hosts::ManagedHost;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, EventEmitter, IntoElement, ParentElement, Styled, Window,
    div, px,
};
use muxus_ui::label::label;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::{Button, IconButton};

use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent};

impl SessionSidebar {
    /// The bar, while the selection resolves to at least one host.
    pub(crate) fn selection_bar(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        selection_bar(self.selected_hosts(), theme, cx, |this, cx| {
            this.clear_selection(cx)
        })
    }

    /// Let go of every selected host.
    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() || self.anchor.is_some() {
            self.selection.clear();
            self.anchor = None;
            cx.notify();
        }
    }
}

/// The bar for `hosts`, or nothing when none is selected; the hosts tab shows the
/// same one under its list.
pub(crate) fn selection_bar<V: EventEmitter<SidebarEvent>>(
    hosts: Vec<ManagedHost>,
    theme: &Theme,
    cx: &mut Context<V>,
    clear: fn(&mut V, &mut Context<V>),
) -> Option<AnyElement> {
    if hosts.is_empty() {
        return None;
    }
    let p = theme.palette;
    let count = hosts.len();
    fn action<V: EventEmitter<SidebarEvent>>(
        action: SidebarAction,
        cx: &mut Context<V>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(SidebarEvent::Action(action.clone())))
    }
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .px(px(10.))
            .py(px(6.))
            .border_t_1()
            .border_color(p.divider)
            .child(
                div().flex_1().min_w_0().child(
                    label(format!("{count} selected"))
                        .size(theme.typography.body2.size)
                        .line_height(theme.typography.body2.line_height)
                        .color(p.text.primary),
                ),
            )
            .child(
                Button::new("selection-edit", "Edit…")
                    .contained()
                    .start_icon("EditOutlined")
                    .on_click(action(SidebarAction::EditHosts(hosts.clone()), cx)),
            )
            .child(
                IconButton::new("selection-move", "DriveFileMoveOutlined")
                    .tooltip("Move to folder…")
                    .on_click(action(SidebarAction::MoveHosts(hosts.clone()), cx)),
            )
            .child(
                // Scripts drops what cannot run one (non-SSH and system OpenSSH hosts)
                // and says so, as the client's `openScriptsFor` does.
                IconButton::new("selection-run-script", "TerminalOutlined")
                    .tooltip("Run script…")
                    .on_click(action(
                        SidebarAction::RunScript {
                            hosts: hosts.clone(),
                            what: "The selection".into(),
                        },
                        cx,
                    )),
            )
            .child(
                IconButton::new("selection-delete", "DeleteOutlined")
                    .tooltip("Delete")
                    .on_click(action(SidebarAction::DeleteHosts(hosts), cx)),
            )
            .child(
                IconButton::new("selection-clear", "Close")
                    .tooltip("Clear selection (Esc)")
                    .on_click(cx.listener(move |this, _, _, cx| clear(this, cx))),
            )
            .into_any_element(),
    )
}
