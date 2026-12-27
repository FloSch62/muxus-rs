//! What the Hosts panel says and offers of the servers that keep a host's sessions: the
//! mark and the notes at the end of a host's row (`RexHostMark.tsx`), the group of the
//! hosts with kept sessions that are no hosts of the sidebar (`UnsavedRexHosts` of
//! `SidebarPinnedRows.tsx`), and the drag of a session among the sessions of its host
//! (`SessionRow.tsx` with `state/session-drag.ts`).
//!
//! What a mark says is `muxus_app::features::rex::host_mark`'s; here it is put on the
//! panel's rows and what it asks goes to the window.

use std::sync::Arc;
use std::time::Duration;

use muxus_app::features::rex::host_mark::{
    AGO_TICK_MS, HostMarkAsk, MarkLink, host_mark, host_mark_element, host_mark_speaks, host_notes,
    host_notes_element, listing_stale, mark_link,
};
use muxus_app::features::rex::save_host::typed_target;
use muxus_app::features::tmux::records::kept_servers_label;
use muxus_app::hosts::VisibleNode;
use muxus_app::hosts::sidebar_sessions::{HostSessionRow, HostSessions, KeptListing, SessionNode};
use muxus_app::sidebar::row_clicks::click_opens_row;
use muxus_app::sidebar::row_style::{TREE_BASE_INSET, TREE_CHEVRON_SLOT, indent_px};
use muxus_app::sidebar::session_drag::{SessionDrag, SessionDragSource, SessionDropTarget};
use muxus_app::state::tab_state::Edge;
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, DragMoveEvent, ElementId, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Task, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Theme;

use crate::ui::canvas_drop::{DraggedSession, session_row_drag};
use crate::ui::sidebar::{
    SessionSidebar, SidebarAction, SidebarEvent, UNSAVED_KEPT_KEY, close_tabs_label, host_label,
    label_text, now_ms, row_shell,
};
use crate::ui::sidebar_menus::{KeptAsk, NewOn, SidebarMenu};
use crate::ui::sidebar_rows::{ROW_GAP, row_action, row_chevron, row_note};
use crate::ui::sidebar_stops::{clicks_of, row_stop};

/// What the panel keeps for the rows of the hosts that keep sessions.
#[derive(Default)]
pub(crate) struct KeptPanel {
    /// The session being dragged among its neighbours, and where it would land
    /// (`useSessionDragStore`).
    pub(crate) drag: SessionDrag,
    /// The row the pointer was last over while it aimed.
    aimed_row: Option<String>,
    /// Writes "read 5 min ago" again while a row says it.
    ago_tick: Option<Task<()>>,
}

impl SessionSidebar {
    /// `RexHostNotes` of a row: that its host cannot be reached, and how old the sessions
    /// listed beneath it are, in the room its name leaves. `group` is the row's.
    pub(crate) fn kept_notes(
        &self,
        kept: &KeptListing,
        group: &SharedString,
        theme: &Theme,
    ) -> Div {
        host_notes_element(&host_notes(kept, now_ms()), group, theme)
    }

    /// `RexHostMark` of a row: nothing while the host's sessions are read as they are, and
    /// otherwise why they are not, with one click to do something about it. `terse`: the
    /// row says the rest in its notes.
    pub(crate) fn kept_mark(
        &self,
        row: &str,
        kept: &KeptListing,
        terse: bool,
        end_inset: f32,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let mark = host_mark(kept, terse, now_ms())?;
        let entity = cx.entity().downgrade();
        let key = kept.host.key.clone();
        Some(host_mark_element(
            row,
            &mark,
            end_inset,
            theme,
            move |ask, _, cx| {
                let ask = match ask {
                    HostMarkAsk::StopConnecting => KeptAsk::StopConnecting,
                    HostMarkAsk::StartServer => KeptAsk::StartServer,
                    // Sign in, try again, or read: each connects for the host's sessions.
                    HostMarkAsk::Connect => KeptAsk::Read,
                };
                let key = key.clone();
                let _ = entity.update(cx, |_, cx| {
                    cx.emit(SidebarEvent::Action(SidebarAction::KeptSessions {
                        key,
                        ask,
                    }));
                });
            },
        ))
    }

    /// The ages the rows say ("read 5 min ago", "Last seen 5 min ago") are written again
    /// every half minute, while a host is listed as it was last seen.
    pub(crate) fn tick_ages(&mut self, cx: &mut Context<Self>) {
        let stale = self
            .feed
            .listings
            .iter()
            .any(|listing| listing_stale(Some(listing)));
        if !stale {
            self.kept.ago_tick = None;
            return;
        }
        if self.kept.ago_tick.is_some() {
            return;
        }
        self.kept.ago_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(AGO_TICK_MS))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// The hosts kept sessions are listed for that are no hosts of the sidebar, as the
    /// group above the tree shows them: none while the panel is narrowed to what runs and
    /// nothing runs on them.
    pub(crate) fn unsaved_hosts(&self) -> Vec<(&String, &HostSessions, &KeptListing)> {
        self.sessions
            .unsaved
            .iter()
            .filter_map(|key| {
                let entry = self.sessions.by_key.get(key)?;
                let kept = entry.kept.as_ref()?;
                if self.active_only && !self.sessions.active.contains(key) {
                    return None;
                }
                Some((key, entry, kept))
            })
            .collect()
    }

    /// `UnsavedRexHosts`: the hosts kept sessions are listed for that are no hosts of the
    /// sidebar, such as a destination that was only typed. They have no folder to be listed
    /// in, so they get a group of their own above the tree, where each can be saved as a
    /// host and filed like any other.
    pub(crate) fn unsaved_host_rows(
        &self,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = theme.palette;
        let hosts = self.unsaved_hosts();
        if hosts.is_empty() {
            return Vec::new();
        }
        let open = self.sessions_expanded(UNSAVED_KEPT_KEY);
        let chevron = icon("ChevronRight", 16., p.text.disabled).with_transformation(
            Transformation::rotate(radians(if open {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            })),
        );
        let mut rows = vec![
            row_stop(
                row_shell("unsaved-kept-hosts".into(), 0, None, theme),
                &self.stop("unsaved-kept-hosts", cx),
                theme,
            )
            .gap(px(4.))
            .cursor_pointer()
            .child(chevron)
            .child(div().flex_1().min_w_0().child(
                label_text("Session hosts not saved".into(), p.text.secondary, 550.).size(12.),
            ))
            .child(
                div().flex_none().min_w(px(14.)).flex().justify_end().child(
                    label(hosts.len().to_string())
                        .size(11.)
                        .line_height(16.5)
                        .color(p.text.disabled)
                        .no_truncate(),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.set_sessions_expanded(UNSAVED_KEPT_KEY, !open, cx);
            }))
            .into_any_element(),
        ];
        if !open {
            return rows;
        }
        for (key, entry, kept) in hosts {
            rows.push(self.unsaved_host_row(key, entry, kept, theme, cx));
            let foldable = !entry.rows.is_empty();
            if foldable && self.sessions_expanded(key) {
                let beneath = self.rows_beneath(entry);
                rows.extend(self.pinned_session_rows(&beneath, theme, window, cx));
            }
        }
        rows
    }

    /// The row of one host of that group.
    fn unsaved_host_row(
        &self,
        key: &str,
        entry: &HostSessions,
        kept: &KeptListing,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let host = &kept.host;
        let foldable = !entry.rows.is_empty();
        let expanded = foldable && self.sessions_expanded(key);
        let open_tabs = entry.tab_ids.len();
        let group: SharedString = format!("unsaved-host-{key}").into();
        // A destination that was only typed is opened as it was typed.
        let target = typed_target(host);
        let stop = self.stop(&format!("unsaved-host-{key}"), cx);
        let mut row = row_stop(
            row_shell(
                ElementId::Name(format!("unsaved-host-{key}").into()),
                0,
                None,
                theme,
            ),
            &stop,
            theme,
        )
        .group(group.clone())
        .gap(px(ROW_GAP))
        .cursor_pointer();
        if foldable {
            let toggle_key = key.to_owned();
            let entity = cx.entity().downgrade();
            row = row.child(row_chevron(
                ElementId::Name(format!("unsaved-chevron-{key}").into()),
                expanded,
                false,
                theme,
                Some(Box::new(move |_, _, cx| {
                    let key = toggle_key.clone();
                    let _ = entity.update(cx, |this, cx| {
                        this.set_sessions_expanded(&key, !expanded, cx);
                    });
                })),
            ));
        }
        let color = host.color().and_then(try_hex);
        row = row
            .child(
                div()
                    .flex()
                    .flex_none()
                    .when(!foldable, |el| el.ml(px(TREE_CHEVRON_SLOT)))
                    .child(icon("DnsOutlined", 16., color.unwrap_or(p.text.secondary))),
            )
            // Gives way before "Save as host" does, which would show dots for a hair's
            // breadth.
            .child(
                div()
                    .flex_initial()
                    .flex_shrink(1_000_000.)
                    .min_w(px(28.))
                    .child(host_label(host.label.clone().into(), p.sidebar_ink)),
            );
        if !expanded && entry.live_tabs > 0 {
            row = row.child(div().flex_none().child(row_note(
                format!("{} open", entry.live_tabs),
                p.text.secondary,
            )));
        }
        // Takes the room the name leaves, with or without something to say in it.
        row = row.child(self.kept_notes(kept, &group, theme));
        if let Some(target) = target.clone() {
            row = row.child(self.new_on_row(
                &group,
                ElementId::Name(format!("unsaved-new-{key}").into()),
                NewOn::Typed {
                    key: key.to_owned(),
                    target: target.clone(),
                },
                Some(kept),
                SidebarEvent::Action(SidebarAction::OpenTypedHost {
                    target,
                    new_session: true,
                }),
                cx,
            ));
        }
        if open_tabs > 0 {
            let ids = entry.tab_ids.clone();
            let entity = cx.entity().downgrade();
            row = row.child(row_action(
                &group,
                ElementId::Name(format!("unsaved-close-{key}").into()),
                "Close",
                close_tabs_label(open_tabs, Some(kept_servers_label(Some(&kept.record)))),
                move |_, _, cx| {
                    let ids = ids.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::CloseTabs(ids)));
                    });
                },
            ));
        }
        {
            let menu_key = key.to_owned();
            let entity = cx.entity().downgrade();
            row = row.child(row_action(
                &group,
                ElementId::Name(format!("unsaved-menu-{key}").into()),
                "MoreVert",
                format!("Options for {}", host.label),
                move |event, _, cx| {
                    let key = menu_key.clone();
                    let position = event.mouse_position().unwrap_or_default();
                    let _ = entity.update(cx, |this, cx| {
                        this.menu = Some(SidebarMenu::KeptHost { key, position });
                        cx.notify();
                    });
                },
            ));
        }
        // Beside a mark that is spelled out there is no room for a second one: the menu
        // saves too.
        if target.is_some() && !host_mark_speaks(kept) {
            let save_key = key.to_owned();
            let entity = cx.entity().downgrade();
            row = row.child(mark_link(
                &format!("save-{key}"),
                MarkLink {
                    words: "Save as host".into(),
                    tooltip: "Save it as a host of the sidebar, so it can go in a folder".into(),
                    warning: false,
                    joined: false,
                    end_inset: 0.,
                    shrinks: true,
                },
                theme,
                move |_, cx| {
                    let key = save_key.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::SaveKeptHost { key }));
                    });
                },
            ));
        }
        row = row.children(self.kept_mark(key, kept, true, 0., theme, cx));
        if let Some(target) = target {
            let (middle, shifted) = (target.clone(), target.clone());
            row = row
                // Shift+Enter on the row opens another session (`onShiftEnter`).
                .on_key_down(cx.listener(move |_, event: &KeyDownEvent, _, cx| {
                    let keystroke = &event.keystroke;
                    if keystroke.key != "enter" || !keystroke.modifiers.shift {
                        return;
                    }
                    cx.stop_propagation();
                    cx.emit(SidebarEvent::Action(SidebarAction::OpenTypedHost {
                        target: shifted.clone(),
                        new_session: true,
                    }));
                }))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if !click_opens_row(clicks_of(event), this.open_gesture) {
                        return;
                    }
                    cx.emit(SidebarEvent::Action(SidebarAction::OpenTypedHost {
                        target: target.clone(),
                        new_session: false,
                    }));
                }))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |_, _, _, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::OpenTypedHost {
                            target: middle.clone(),
                            new_session: true,
                        }));
                    }),
                );
        }
        let menu_key = key.to_owned();
        row.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                // The panel offers its own menu on empty space; this row has one.
                cx.stop_propagation();
                this.menu = Some(SidebarMenu::KeptHost {
                    key: menu_key.clone(),
                    position: event.position,
                });
                cx.notify();
            }),
        )
        .into_any_element()
    }

    /// A row beneath a host as part of the drag of a session among the sessions of its
    /// host: a session's row is picked up, and every row of a session says where the
    /// dragged one would land. Its terminals stand for it: over one of them the session
    /// would land after the whole of it. `depth` is where the row is drawn.
    pub(crate) fn with_session_drag(
        &self,
        shell: Stateful<Div>,
        row: &VisibleNode,
        node: &Arc<SessionNode>,
        depth: usize,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // The one drag of the row (`draggable` of `SessionRow.tsx`): where it is let go says
        // what it was. On a row of the same host the session goes there among its
        // neighbours; on a pane or a row of tabs it leaves the list and opens there
        // (`ui::canvas_drop`).
        let mut shell = session_row_drag(shell, node, cx);
        let (host, session, is_session) = match &node.row {
            HostSessionRow::KeptSession { host, session, .. } => {
                (host.key.clone(), session.id.clone(), true)
            }
            HostSessionRow::KeptTerminal { host, session, .. } => {
                (host.key.clone(), session.id.clone(), false)
            }
            HostSessionRow::Tab { .. } => return shell,
        };
        let drag = &self.kept.drag;
        if drag.drags(&host, &session) {
            shell = shell.opacity(0.4);
        }
        // The line of where it would land: before a session on the session's own row, after
        // it under the last row that stands for it.
        let last_of_session = if is_session {
            !row.expanded.unwrap_or(false)
        } else {
            row.pos_in_set == row.set_size
        };
        let line = match drag.aimed_at(&host, &session) {
            Some(Edge::Before) if is_session => Some(Edge::Before),
            Some(Edge::After) if last_of_session => Some(Edge::After),
            _ => None,
        };
        if let Some(edge) = line {
            // At the session's indent, whichever of its rows draws it.
            let left = indent_px(depth.saturating_sub(usize::from(!is_session)));
            let line = div()
                .absolute()
                .left(px(left))
                .right(px(TREE_BASE_INSET))
                .h(px(2.))
                .rounded(px(2.))
                .bg(theme.palette.primary.main);
            shell = shell.child(match edge {
                Edge::Before => line.top(px(-1.)),
                Edge::After => line.bottom(px(-1.)),
            });
        }
        let row_key = row.key.clone();
        let (over_host, over_session) = (host.clone(), session.clone());
        shell
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedSession>, _, cx| {
                    let position = event.event.position;
                    let upper = event.bounds.contains(&position).then(|| {
                        position.y < event.bounds.origin.y + event.bounds.size.height / 2.
                    });
                    let over = SessionRowUnder {
                        row: &row_key,
                        host: &over_host,
                        session: &over_session,
                        is_session,
                    };
                    this.session_drag_over(over, upper, cx);
                }),
            )
            .on_drop(cx.listener(move |this, _: &DraggedSession, _, cx| {
                this.session_dropped(&host, cx);
            }))
    }

    /// The pointer moved during the drag of a session: over the upper or the lower half of
    /// a row of the same host, or (`None`) not over that row.
    fn session_drag_over(
        &mut self,
        over: SessionRowUnder<'_>,
        upper: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.kept.drag.source.clone() else {
            return;
        };
        if source.host != over.host {
            return;
        }
        let Some(upper) = upper else {
            // The pointer left the row it aimed at: nothing is aimed at until it is over
            // another.
            if self.kept.aimed_row.as_deref() == Some(over.row) {
                self.kept.aimed_row = None;
                if self.kept.drag.aim(None) {
                    cx.notify();
                }
            }
            return;
        };
        self.kept.aimed_row = Some(over.row.to_owned());
        // Over itself there is nowhere to go, but the drag is still the list's own.
        let target = (source.session != over.session).then(|| SessionDropTarget {
            session: over.session.to_owned(),
            edge: if over.is_session && upper {
                Edge::Before
            } else {
                Edge::After
            },
        });
        if self.kept.drag.aim(target) {
            cx.notify();
        }
    }

    /// The dragged session was dropped on a row of `host`: it goes where the line was.
    fn session_dropped(&mut self, host: &str, cx: &mut Context<Self>) {
        let drag = std::mem::take(&mut self.kept.drag);
        self.kept.aimed_row = None;
        cx.notify();
        let (Some(source), Some(target)) = (drag.source, drag.target) else {
            return;
        };
        if source.host != host {
            return;
        }
        cx.emit(SidebarEvent::Action(SidebarAction::PlaceSession {
            host: source.host,
            session: source.session,
            target: target.session,
            edge: target.edge,
        }));
    }

    /// The row of a session was picked up (`onDragStart` of `SessionRow.tsx`): a session a
    /// server keeps can go to another place among the sessions of its host from now on
    /// (`movable`), and nothing else is dragged among them.
    pub(crate) fn session_row_picked_up(&mut self, node: &SessionNode, cx: &mut Context<Self>) {
        self.kept.aimed_row = None;
        let changed = match &node.row {
            HostSessionRow::KeptSession { host, session, .. } => {
                self.kept.drag.start(SessionDragSource {
                    host: host.key.clone(),
                    session: session.id.clone(),
                })
            }
            _ => self.kept.drag.end(),
        };
        if changed {
            cx.notify();
        }
    }

    /// A drag of a session that ended somewhere else leaves no line behind.
    pub(crate) fn settle_session_drag(&mut self, cx: &App) {
        if self.kept.drag.source.is_some() && !cx.has_active_drag() {
            self.kept.drag.end();
            self.kept.aimed_row = None;
        }
    }
}

/// The row of a kept session, or of one of its terminals, the pointer is asked about.
struct SessionRowUnder<'a> {
    row: &'a str,
    host: &'a str,
    session: &'a str,
    /// The session's own row, not one of its terminals.
    is_session: bool,
}
