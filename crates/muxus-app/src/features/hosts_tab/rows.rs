//! What a card or a table row lists beneath its host: a session a server keeps, one of its
//! terminals, or a tab of this window open to the host
//! (`components/sidebar/SessionRow.tsx`, `session-row-parts.tsx` and the `SessionRows` of
//! `SidebarPinnedRows.tsx` at v0.18.0, as `CardRows` and `TableRunningRows` show them).
//!
//! The rows are the sidebar's: the mark says how one stands, the name follows, then what
//! tells it from its neighbours, and it closes its tabs from a button of its own.

use std::sync::Arc;

use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{Status, Theme};
use muxus_ui::widgets::{IconButton, Tooltip, WorkingRing};

use super::model::session_row_key;
use super::view::{HostsTab, HostsTabEvent, key_press};
use crate::features::rex::host_mark::session_mark;
use crate::features::tmux::names::whereabouts;
use crate::hosts::sidebar_sessions::{HostSessionRow, SessionNode, read_ago};
use crate::hosts::{RowNode, VisibleNode};
use crate::sidebar::row_clicks::click_opens_row;
use crate::sidebar::row_style::{
    TREE_CHEVRON_SLOT, TREE_ROW_END, TREE_ROW_GAP, TREE_ROW_HEIGHT, indent_px,
};
use crate::sidebar::session_row_status::{
    SessionStatus, StatusColor, StatusIcon, session_row_status,
};
use crate::state::tab_state::TabStatus;

/// The gap the rows keep between their parts.
pub(super) const ROW_GAP: f32 = 6.;
/// Width of the chevron itself; with the row's gap it fills the slot a folder's chevron takes.
const CHEVRON_WIDTH: f32 = TREE_CHEVRON_SLOT - ROW_GAP;
/// The height the quiet text of a row is held to.
const DETAIL_LINE: f32 = 18.;
/// How far a name is cut for the sake of what a program reports, before the report goes
/// instead (`NAME_FLOOR`).
const NAME_FLOOR: f32 = 84.;

/// `treeLabelSx`: 13px, -0.1px tracking, one line.
pub(super) fn label_text(text: impl Into<SharedString>, ink: Hsla, weight: f32) -> Label {
    // Electron draws these rows' text one device pixel below the line model's baseline;
    // the nudge follows it.
    label(text)
        .size(13.)
        .weight(weight)
        .line_height(19.5)
        .tracking(-0.1)
        .color(ink)
        .nudge(0.5)
}

/// `rowNoteTextSx`: the quiet text of a row, on one line.
pub(super) fn row_note(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(11.5)
        .tracking(-0.1)
        .line_height(DETAIL_LINE)
        .color(color)
}

/// `RowFillingDetail`: what fills the row after its name, and is the first to give way.
fn row_filling_detail(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(DETAIL_LINE))
        .overflow_hidden()
        .child(row_note(text, theme.palette.text.secondary))
}

/// `RowChevron`: the chevron of a row that lists something beneath it, a target of its
/// own. `hidden` keeps its place, so names stay in one column.
fn row_chevron(
    id: ElementId,
    open: bool,
    hidden: bool,
    theme: &Theme,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let chevron = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CHEVRON_WIDTH))
        .rounded(px(4.));
    if hidden {
        return chevron.into_any_element();
    }
    chevron
        .child(
            icon("ChevronRight", 14., p.text.secondary).with_transformation(
                Transformation::rotate(radians(if open {
                    std::f32::consts::FRAC_PI_2
                } else {
                    0.
                })),
            ),
        )
        .cursor_pointer()
        .hover(move |s| s.bg(p.action.selected))
        // The row beneath must not take the press for itself.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_toggle(event, window, cx);
        })
        .tooltip(Tooltip::text(if open {
            "Hide its terminals"
        } else {
            "Show its terminals"
        }))
        .into_any_element()
}

/// `RowAction`: a button of a row or of a card's line that only shows while that is
/// hovered. Until then it takes no width (nor the gap before it), which goes to the name.
pub(super) fn row_action(
    group: &SharedString,
    id: ElementId,
    glyph: &'static str,
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    // Where the row is hovered is known only once it is painted, and a width has to be
    // known before that. So the width follows what the last frame found, which only an
    // element with an id remembers, and only one that is painted hears of the pointer: it
    // is clipped to no width instead of being hidden.
    let name = match &id {
        ElementId::Name(name) => name.clone(),
        _ => SharedString::default(),
    };
    div()
        .id(id.clone())
        .debug_selector(move || format!("row-action-{name}"))
        .flex_none()
        .w(px(0.))
        .ml(px(-ROW_GAP))
        .overflow_hidden()
        .group_hover(group.clone(), unfolded)
        // Neither the line beneath nor a drag of it starts from the button.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            IconButton::new(id, glyph)
                .icon_size(15.)
                .padding(1.)
                .skip_tab()
                .tooltip(tooltip)
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_click(event, window, cx);
                }),
        )
}

/// A `RowAction` as it shows (`width: 'auto', ml: 0` of `revealRowActionsSx`).
pub(super) fn unfolded(style: StyleRefinement) -> StyleRefinement {
    style.w_auto().ml(px(0.))
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// `sessionStatusColor`.
fn status_color(status: &SessionStatus, theme: &Theme) -> Hsla {
    match status.color {
        Some(StatusColor::Warning) => theme.status_text_color(Status::Warning),
        Some(StatusColor::Info) => theme.status_text_color(Status::Info),
        Some(StatusColor::Success) => theme.status_text_color(Status::Success),
        Some(StatusColor::Error) => theme.status_text_color(Status::Error),
        None => theme.palette.text.secondary,
    }
}

/// `SessionStatusIcon`: the icon stays visible when the row runs out of space for the
/// label. `open` stands for a session with nothing to report: what its tab shows, where
/// that is not a terminal.
fn status_icon(status: &SessionStatus, open: &'static str, theme: &Theme) -> Div {
    let color = status_color(status, theme);
    let glyph = match status.icon {
        StatusIcon::Terminal => open,
        StatusIcon::Connecting => "Sync",
        StatusIcon::Offline => "CloudOffOutlined",
        StatusIcon::Unlinked => "LinkOffOutlined",
        StatusIcon::Clock => "AccessTimeOutlined",
        StatusIcon::Permission => "ShieldOutlined",
        StatusIcon::Question => "HelpOutlined",
        StatusIcon::Auth => "LockOutlined",
        StatusIcon::Waiting => "HourglassEmpty",
        StatusIcon::Done => "Check",
        StatusIcon::Failed => "ErrorOutlineOutlined",
        StatusIcon::Working => "",
    };
    let mark = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.));
    if status.icon == StatusIcon::Working {
        mark.child(
            WorkingRing::new(12., color)
                .thickness(6.)
                .progress(status.progress.map(|value| value as f32))
                // A share of the whole is only read against the whole.
                .track(status.progress.is_some()),
        )
    } else {
        mark.child(icon(glyph, 14., color))
    }
}

impl HostsTab {
    /// The rows beneath one host, in the box the card or the table row gives them: each
    /// 26px high, a pixel apart and a pixel from the box's padding (the margins of
    /// `treeRowSx`).
    pub(super) fn session_rows(
        &self,
        host_key: &str,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let rows = self.running.get(host_key).filter(|rows| !rows.is_empty())?;
        Some(
            div()
                .flex()
                .flex_col()
                .py(px(TREE_ROW_GAP))
                .gap(px(TREE_ROW_GAP))
                .children(rows.iter().filter_map(|row| {
                    let RowNode::Session(node) = &row.node else {
                        return None;
                    };
                    Some(self.session_row(row, node, theme, window, cx))
                })),
        )
    }

    /// `SessionRow`: one thing that runs on a host, on a row beneath it.
    fn session_row(
        &self,
        row: &VisibleNode,
        node: &Arc<SessionNode>,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let data = &node.row;
        let foldable = row.expanded.is_some();
        let expanded = row.expanded.unwrap_or(false);
        let key = row.key.clone();
        let group: SharedString = format!("hosts-tab-session-{key}").into();
        let hover = theme.components.list_hover;

        let stale = match data {
            HostSessionRow::KeptSession { live, .. }
            | HostSessionRow::KeptTerminal { live, .. } => !live,
            HostSessionRow::Tab { .. } => false,
        };
        let is_current = match data {
            HostSessionRow::KeptSession { current, .. } => *current && !expanded,
            HostSessionRow::KeptTerminal { current, .. } | HostSessionRow::Tab { current, .. } => {
                *current
            }
        };
        let status = session_row_status(data, expanded, &self.feed.reports);
        let has_open_tab = match data {
            HostSessionRow::KeptSession { tab_ids, .. } => !tab_ids.is_empty(),
            HostSessionRow::KeptTerminal { tab_id, .. } => tab_id.is_some(),
            HostSessionRow::Tab { .. } => true,
        };

        let (detail, close_label): (String, Option<String>) = match data {
            HostSessionRow::KeptSession {
                session,
                terminals,
                tab_ids,
                ..
            } => {
                let open = tab_ids.len();
                let detail = if terminals.len() > 1 {
                    plural(terminals.len(), "terminal")
                } else {
                    whereabouts(session, terminals.first())
                };
                let close = (open > 0).then(|| {
                    format!(
                        "Close {}. The session keeps running.",
                        if open == 1 {
                            "its tab".to_string()
                        } else {
                            format!("its {open} tabs")
                        }
                    )
                });
                (detail, close)
            }
            HostSessionRow::KeptTerminal {
                terminal, tab_id, ..
            } => (
                terminal.cwd.clone().unwrap_or_default(),
                tab_id
                    .is_some()
                    .then(|| "Close its tab. The terminal keeps running.".to_string()),
            ),
            HostSessionRow::Tab {
                status: tab_status,
                cwd,
                detaches,
                ..
            } => (
                if *tab_status == TabStatus::Connected {
                    cwd.clone().unwrap_or_default()
                } else {
                    String::new()
                },
                Some(
                    if *detaches {
                        "Close the tab. Its terminal keeps running."
                    } else {
                        "Close the tab"
                    }
                    .to_string(),
                ),
            ),
        };

        let toggle_key = key.clone();
        let entity = cx.entity().downgrade();
        let chevron = row_chevron(
            ElementId::Name(format!("hosts-tab-session-chevron-{key}").into()),
            expanded,
            !foldable,
            theme,
            move |_, _, cx| {
                let key = toggle_key.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.set_sessions_expanded(&key, !expanded, cx);
                });
            },
        );

        let status_label = status.as_ref().and_then(|status| status.label.clone());
        let mut name = label_text(
            node.label.clone(),
            // A kept session that is open here reads like the tab it is.
            if matches!(data, HostSessionRow::KeptSession { .. }) && has_open_tab {
                p.text.primary
            } else {
                p.sidebar_ink
            },
            450.,
        );
        if stale {
            name = name.color(muxus_ui::color::alpha(p.sidebar_ink, 0.72));
        }
        // Around the name and what a program reports (`rowTextSx`). Too narrow for both,
        // the row first cuts its name, down to a width that still tells it from its
        // neighbours; narrower still the report goes, whole, and the name has the row: it
        // wraps onto a second line, which the box does not show.
        let mut lead = div()
            .flex()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(px(NAME_FLOOR))
            .min_w_0()
            .h(px(20.))
            .items_center()
            .gap(px(ROW_GAP))
            .child(div().flex_shrink(1.).min_w(px(28.)).child(name));
        if status_label.is_none() && !detail.is_empty() {
            lead = lead.child(row_filling_detail(detail.clone(), theme));
        }
        let mut text = div()
            .flex()
            .flex_wrap()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(ROW_GAP))
            .h(px(20.))
            .overflow_hidden()
            .child(lead);
        if let Some(said) = &status_label {
            let status = status.as_ref().expect("a label comes with its status");
            let said = if stale {
                self.last_seen(&node.host_key)
            } else {
                said.clone()
            };
            text = text.child(
                div()
                    .flex_none()
                    .child(row_note(said, status_color(status, theme)).no_truncate()),
            );
        }

        let open_node = node.clone();
        let menu_node = node.clone();
        // Only a session moves among its neighbours (`movable`).
        let moved = matches!(data, HostSessionRow::KeptSession { .. }).then(|| node.clone());
        let named = format!("hosts-tab-session-row-{key}");
        // Each row is a tab stop of its own (`SessionRows`), marked as a list's button is
        // while it has the keys from the keyboard (`.Mui-focusVisible`).
        let focus = self.session_row_focus(&key, cx);
        let focused = p.action.focus;
        let shell = div()
            .id(ElementId::Name(named.clone().into()))
            .debug_selector(move || named)
            .track_focus(&focus)
            .focus_visible(move |s| s.bg(focused));
        // A session is dragged to another place among the sessions of its host.
        let mut el = self
            .with_session_drag(shell, row, node, theme, cx)
            .group(group.clone())
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .mx(px(6.))
            .h(px(TREE_ROW_HEIGHT))
            .py(px(2.))
            .pr(px(TREE_ROW_END))
            .pl(px(indent_px(row.depth)))
            .rounded(px(6.))
            .gap(px(ROW_GAP))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .when(is_current, |el| el.bg(p.action.selected))
            // A press on what a host lists is no press on the host: it neither takes the
            // keys of the list to the host nor drags it. The row has the keys from then on,
            // as a button that is pressed has; the buttons of the row leave them where
            // they are.
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if !window.default_prevented() {
                    window.focus(&focus, cx);
                }
                cx.stop_propagation();
            })
            // `onKeyDown` of the row: Alt+Up and Alt+Down are the row's own, also where no
            // neighbour is on that side.
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if let Some(node) = &moved
                    && let Some(step) = session_row_key(key_press(event))
                {
                    cx.stop_propagation();
                    this.move_session(node, step, cx);
                }
            }))
            .child(chevron)
            .children(
                status
                    .as_ref()
                    .map(|status| status_icon(status, self.tab_icon(data), theme)),
            )
            .child(text)
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let clicks = if event.is_keyboard() {
                    0
                } else {
                    event.click_count() as u32
                };
                if click_opens_row(clicks, this.open_gesture) {
                    cx.emit(HostsTabEvent::OpenSession(open_node.clone()));
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    // The host's line has a menu of its own; this row has one too.
                    cx.stop_propagation();
                    cx.emit(HostsTabEvent::SessionMenu {
                        node: menu_node.clone(),
                        position: event.position,
                    });
                }),
            );
        if let Some(close_label) = close_label {
            let close_node = node.clone();
            let entity = cx.entity().downgrade();
            el = el.child(row_action(
                &group,
                ElementId::Name(format!("hosts-tab-session-close-{key}").into()),
                "Close",
                close_label,
                move |_, _, cx| {
                    let node = close_node.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(HostsTabEvent::CloseSession(node));
                    });
                },
            ));
        }
        if !matches!(data, HostSessionRow::Tab { .. }) {
            let menu_node = node.clone();
            let entity = cx.entity().downgrade();
            el = el.child(row_action(
                &group,
                ElementId::Name(format!("hosts-tab-session-menu-{key}").into()),
                "MoreVert",
                format!("Options for {}", node.label),
                move |event, _, cx| {
                    let node = menu_node.clone();
                    let position = event.position();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(HostsTabEvent::SessionMenu { node, position });
                    });
                },
            ));
        }
        if let HostSessionRow::KeptSession { session, .. } = data {
            // The mark that says a row is a session a server keeps: it goes on running when
            // its tab closes.
            el = el.child(session_mark(
                &format!("tab-{key}"),
                session.server(),
                theme,
                window,
                cx,
            ));
        }
        if let Some(status) = &status
            && let Some(hint) = status.hint.clone().or_else(|| status.label.clone())
            && status_label.is_none()
        {
            // The icon alone says how the row stands: its words are on hover.
            el = el.tooltip(Tooltip::text(hint));
        }
        el.into_any_element()
    }

    /// What a tab's row shows where its session has nothing to report: the icon of what
    /// the tab shows (`paneIcon`), a terminal for a terminal.
    fn tab_icon(&self, data: &HostSessionRow) -> &'static str {
        match data {
            HostSessionRow::Tab { tab_id, .. } => {
                self.feed.icons.get(tab_id).copied().unwrap_or("Terminal")
            }
            _ => "Terminal",
        }
    }

    /// "Last seen 5 min ago": how old what a row shows is, where it is not read live.
    fn last_seen(&self, host_key: &str) -> String {
        let at = self
            .sessions
            .by_key
            .get(host_key)
            .and_then(|entry| entry.kept.as_ref())
            .map(|kept| kept.record.seen_at)
            .filter(|at| *at > 0);
        match at {
            Some(at) => format!("Last seen {}", read_ago(at, super::view::now_ms())),
            None => "Last seen".to_string(),
        }
    }
}
