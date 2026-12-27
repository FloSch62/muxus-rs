//! What the rows beneath a host and the rows that hold them share
//! (`components/sidebar/session-row-parts.tsx`), and the row of one thing that runs on a
//! host: a session a server keeps, one of its terminals, or a tab open to the host
//! (`SessionRow.tsx`, `SessionStatusIcon.tsx`).

use std::sync::Arc;

use muxus_app::features::rex::host_mark::session_mark;
use muxus_app::features::tmux::names::whereabouts;
use muxus_app::hosts::VisibleNode;
use muxus_app::hosts::session_row_actions::{SessionPlacement, move_session_row};
use muxus_app::hosts::sidebar_sessions::{HostSessionRow, SessionNode, SessionStep};
use muxus_app::sidebar::row_clicks::click_opens_row;
use muxus_app::sidebar::row_style::TREE_CHEVRON_SLOT;
use muxus_app::sidebar::session_row_status::{
    SessionStatus, StatusColor, StatusIcon, session_row_status,
};
use muxus_app::state::tab_state::TabStatus;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{ActiveTheme, Status, Theme};
use muxus_ui::widgets::{IconButton, Tooltip, WorkingRing};

use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent, label_text};
use crate::ui::sidebar_menus::SidebarMenu;

/// The gap the rows keep between their parts.
pub(crate) const ROW_GAP: f32 = 6.;
/// Width of the chevron itself; with the row's gap it fills the slot a folder's chevron takes.
const CHEVRON_WIDTH: f32 = TREE_CHEVRON_SLOT - ROW_GAP;
/// The height the quiet text of a row is held to.
const DETAIL_LINE: f32 = 18.;
/// How far a name is cut for the sake of what a program reports, before the report goes
/// instead (`NAME_FLOOR`).
const NAME_FLOOR: f32 = 84.;

/// `rowNoteTextSx`: the quiet text of a row, on one line.
pub(crate) fn row_note(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(11.5)
        .tracking(-0.1)
        .line_height(DETAIL_LINE)
        .color(color)
}

/// `RowFillingDetail`: what fills the row after its name, and is the first to give way.
pub(crate) fn row_filling_detail(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(DETAIL_LINE))
        .overflow_hidden()
        .child(row_note(text, theme.palette.text.secondary))
}

/// What a click on a part of a row does.
pub(crate) type RowClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// `RowChevron`: the chevron of a row that lists something beneath it. With `on_toggle`
/// it is a target of its own, for a row whose click does something else; `hidden` keeps its
/// place, so names stay in one column.
pub(crate) fn row_chevron(
    id: ElementId,
    open: bool,
    hidden: bool,
    theme: &Theme,
    on_toggle: Option<RowClick>,
) -> AnyElement {
    let p = theme.palette;
    let mut chevron = div()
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
    chevron = chevron.child(
        icon("ChevronRight", 14., p.text.secondary).with_transformation(Transformation::rotate(
            radians(if open {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            }),
        )),
    );
    if let Some(on_toggle) = on_toggle {
        chevron = chevron
            .cursor_pointer()
            .hover(move |s| s.bg(p.action.selected))
            // The row beneath must neither take the focus nor start a drag for it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_toggle(event, window, cx);
            });
    }
    chevron.into_any_element()
}

/// `RowAction`: a row's button that only shows while the row is hovered. Until then it
/// takes no width (nor the row's gap), which goes to the name.
pub(crate) fn row_action(
    group: &SharedString,
    id: ElementId,
    glyph: &'static str,
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    // An element of its own, with what it keeps between frames: where the row is hovered is
    // known only once the row is painted, and a width has to be known before that. So the
    // width follows what the last frame found, which only an element with an id remembers,
    // and only one that is painted hears of the pointer: it is clipped to no width instead
    // of being hidden.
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
        .group_hover(group.clone(), |s| s.w_auto().ml(px(0.)))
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
            // The whole circle shows beneath an arc that says how far the program is.
            WorkingRing::new(12., color)
                .thickness(6.)
                .track(status.progress.is_some())
                .progress(status.progress.map(|value| value as f32)),
        )
    } else {
        mark.child(icon(glyph, 14., color))
    }
}

/// Where a row beneath a host is drawn, and how deep: its place in the tree, less what a
/// flat list drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionRowPlace {
    /// Part of the host tree: it takes the tree's focus and keys.
    Tree(usize),
    /// Above the tree, beneath this computer's row or a host that is not saved.
    Pinned(usize),
}

impl SessionRowPlace {
    /// Tells the parts of a row here from those of the same row drawn in the other place.
    fn name(self) -> &'static str {
        match self {
            SessionRowPlace::Tree(_) => "Tree",
            SessionRowPlace::Pinned(_) => "Pinned",
        }
    }

    fn depth(self) -> usize {
        match self {
            SessionRowPlace::Tree(depth) | SessionRowPlace::Pinned(depth) => depth,
        }
    }
}

impl SessionSidebar {
    /// `SessionRow`: one thing that runs on a host, on a row beneath it. They share one
    /// design. The mark says how it stands (open here, running without a tab, last seen a
    /// while ago, waiting for the person), the name follows, then what tells it from its
    /// neighbours, and the row closes its tabs from a button of its own.
    pub(crate) fn session_row(
        &self,
        row: &VisibleNode,
        node: &Arc<SessionNode>,
        place: SessionRowPlace,
        shell: Stateful<Div>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let theme = &theme;
        let p = theme.palette;
        let data = &node.row;
        let foldable = row.expanded.is_some();
        let expanded = row.expanded.unwrap_or(false);
        let key = row.key.clone();
        let (place, depth) = (place.name(), place.depth());
        let group: SharedString = format!("session-row-{place}-{key}").into();
        // A session is dragged among the sessions of its host, and its row says where one
        // would land.
        let shell = self.with_session_drag(shell, row, node, depth, theme, cx);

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
        let chevron = row_chevron(
            ElementId::Name(format!("session-chevron-{place}-{key}").into()),
            expanded,
            !foldable,
            theme,
            foldable.then(|| {
                let entity = cx.entity().downgrade();
                Box::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    let key = toggle_key.clone();
                    let _ = entity.update(cx, |this, cx| {
                        this.set_sessions_expanded(&key, !expanded, cx);
                    });
                }) as Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>
            }),
        );

        let status_label = status.as_ref().and_then(|status| status.label.clone());
        let mut name = label_text(
            node.label.clone().into(),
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
        let mut el = shell
            .group(group.clone())
            .gap(px(ROW_GAP))
            .cursor_pointer()
            .when(is_current, |el| el.bg(p.action.selected))
            .child(chevron)
            .children(
                status
                    .as_ref()
                    .map(|status| status_icon(status, self.tab_icon(data), theme)),
            )
            .child(text)
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                // The click a row that has the keys makes of Enter and of Space counts
                // none, and opens under either gesture.
                let clicks = if event.is_keyboard() {
                    0
                } else {
                    event.click_count() as u32
                };
                if click_opens_row(clicks, this.open_gesture) {
                    cx.emit(SidebarEvent::Action(SidebarAction::OpenSession(
                        open_node.clone(),
                    )));
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    // The panel offers its own menu on empty space; this row has one.
                    cx.stop_propagation();
                    this.open_session_menu(menu_node.clone(), event.position, cx);
                }),
            );
        if let Some(close_label) = close_label {
            let close_node = node.clone();
            let entity = cx.entity().downgrade();
            el = el.child(row_action(
                &group,
                ElementId::Name(format!("session-close-{place}-{key}").into()),
                "Close",
                close_label,
                move |_, _, cx| {
                    let node = close_node.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::CloseSession(node)));
                    });
                },
            ));
        }
        if !matches!(data, HostSessionRow::Tab { .. }) {
            let menu_node = node.clone();
            let entity = cx.entity().downgrade();
            el = el.child(row_action(
                &group,
                ElementId::Name(format!("session-menu-{place}-{key}").into()),
                "MoreVert",
                format!("Options for {}", node.label),
                move |event, _, cx| {
                    let node = menu_node.clone();
                    let position = event.mouse_position().unwrap_or_default();
                    let _ = entity.update(cx, |this, cx| {
                        this.open_session_menu(node, position, cx);
                    });
                },
            ));
        }
        if let HostSessionRow::KeptSession { session, .. } = data {
            // The mark that says a row is a session a server keeps: it goes on running when
            // its tab closes.
            el = el.child(session_mark(
                &format!("{place}-{key}"),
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

    /// The menu of a row beneath a host opens at `position`.
    pub(crate) fn open_session_menu(
        &mut self,
        node: Arc<SessionNode>,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(SidebarMenu::Session { node, position });
        cx.notify();
    }

    /// Where "Move up" or "Move down" puts a kept session among the sessions of its host:
    /// settled against the list on screen (`moveSessionRow`).
    pub(crate) fn session_placement(
        &self,
        node: &SessionNode,
        up: bool,
    ) -> Option<SessionPlacement> {
        let step = if up {
            SessionStep::Up
        } else {
            SessionStep::Down
        };
        move_session_row(&self.sessions, node, step)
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
            Some(at) => format!(
                "Last seen {}",
                muxus_app::hosts::sidebar_sessions::read_ago(at, crate::ui::sidebar::now_ms())
            ),
            None => "Last seen".to_string(),
        }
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
}
