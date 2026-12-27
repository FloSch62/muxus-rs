//! The hosts as a table (`components/hosts/HostTable.tsx` at v0.18.0): a header whose
//! columns sort, one row a host with the same clicks, menu and drag as a card, and beneath
//! a row what runs on its host. This computer has a row too (`RunTableRow`).

use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, ClickEvent, Context, Div, ElementId, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use muxus_ui::host_name::host_name;
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::Theme;

use super::card::RunItem;
use super::controls::{place, select_mark};
use super::layout::{HOST_CARD_HEIGHT, ListLayout, Rect, TABLE_ROW_HEIGHT, table_columns};
use super::model::{LiveDot, last_used_label, live_dot};
use super::rows::ROW_GAP;
use super::view::{HostsTab, HostsTabEvent};
use crate::hosts::managed::ManagedHost;
use crate::hosts::table::{HOST_KIND_LABELS, HostsTableColumn, HostsTableRow};
use muxus_store::prefs::hosts_table_sort::next_hosts_table_sort;

/// Where a table lists what runs on a host: a step in from the host's icon, as the
/// sidebar's tree does.
const TABLE_RUNNING_INSET: f32 = 26.;

/// `COLUMN_LABELS`, in the order of the columns.
const COLUMNS: [(HostsTableColumn, &str); 6] = [
    (HostsTableColumn::Name, "Name"),
    (HostsTableColumn::Address, "Address"),
    (HostsTableColumn::Folder, "Folder"),
    (HostsTableColumn::Via, "Via"),
    (HostsTableColumn::Kind, "Kind"),
    (HostsTableColumn::LastUsed, "Last used"),
];

/// Where the list of a host's sessions belongs: at its card, or at the name in its row.
pub(super) fn name_box(layout: &ListLayout, host: Rect) -> Rect {
    if layout.cards {
        Rect {
            height: HOST_CARD_HEIGHT,
            ..host
        }
    } else {
        let columns = table_columns(layout.width);
        Rect {
            left: host.left + columns[0],
            top: host.top,
            width: columns[1],
            height: TABLE_ROW_HEIGHT,
        }
    }
}

/// `cellSx`: the text of a cell, on one line.
fn cell_text(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(13.)
        .tracking(-0.1)
        .line_height(19.5)
        .color(color)
}

/// A cell of plain text, as wide as its column.
fn cell(text: impl Into<SharedString>, width: f32, theme: &Theme) -> Div {
    div()
        .flex_none()
        .w(px(width))
        .pr(px(12.))
        .overflow_hidden()
        .child(cell_text(text, theme.palette.text.secondary))
}

/// `TableIcon`: the icon of a row, with the dot of a host that tabs are open to.
fn table_icon(glyph: impl IntoElement, live: Option<LiveDot>, theme: &Theme) -> Div {
    let p = theme.palette;
    let mut mark = div().relative().flex().flex_none().child(glyph);
    if let Some(live) = live {
        // A 7px dot at right -3 / bottom -2 of the icon, inside a 2px ring in the list's
        // colour (the `box-shadow` ring).
        mark = mark.child(
            div()
                .absolute()
                .left(px(10.))
                .top(px(9.))
                .size(px(11.))
                .rounded(px(5.5))
                .bg(p.background_default)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(7.)).rounded(px(3.5)).bg(match live {
                    LiveDot::Connected => p.success.main,
                    LiveDot::Connecting => p.warning.main,
                })),
        );
    }
    mark
}

/// The outline of the row that has the keys, inside the row
/// (`outline: 2px solid primary.main; outlineOffset: -2`).
fn row_ring(theme: &Theme) -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .border_2()
        .border_color(theme.palette.primary.main)
}

/// A row of the table: a host's, or that of something else that opens like one
/// (`tableRowSx`).
fn row_line(id: ElementId, group: &SharedString, selected: bool, theme: &Theme) -> Stateful<Div> {
    let p = theme.palette;
    let hover = if selected {
        alpha(p.primary.main, 0.14)
    } else {
        p.action.hover
    };
    div()
        .id(id)
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(TABLE_ROW_HEIGHT))
        .border_b_1()
        .border_color(p.divider)
        .cursor_pointer()
        .when(selected, |el| el.bg(alpha(p.primary.main, 0.1)))
        .hover(move |s| s.bg(hover))
}

impl HostsTab {
    /// `TableHeader`: the box that selects every host shown, and the columns, each a
    /// button that sorts by it.
    pub(super) fn table_header(
        &self,
        rect: Rect,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let columns = table_columns(rect.width);
        let all = self.selection.all_selected(&self.ordered);
        let some = !self.selection.keys.is_empty();
        let mut header = place(div().id("hosts-tab-table-header"), &rect)
            .flex()
            .items_center()
            .bg(p.background_default)
            .border_b_1()
            .border_color(p.divider)
            // The rows scroll beneath it and take no clicks through it.
            .occlude()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w(px(columns[0]))
                    .child(
                        select_mark("hosts-tab-select-all".into(), all, some && !all, theme)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.selection.toggle_all(&this.ordered);
                                cx.notify();
                            })),
                    ),
            );
        for (index, (column, text)) in COLUMNS.into_iter().enumerate() {
            let id: SharedString = format!("hosts-tab-column-{text}").into();
            let active = self.sort.column == Some(column);
            let ink = if active || self.is_hot(&id) {
                p.text.primary
            } else {
                p.text.secondary
            };
            let mut button = div()
                .id(ElementId::Name(id.clone()))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .w(px(columns[index + 1]))
                .h_full()
                .pr(px(12.))
                .cursor_pointer()
                .child(
                    label(text)
                        .size(12.)
                        .weight(550.)
                        .tracking(-0.1)
                        .line_height(18.)
                        .color(ink)
                        .no_truncate(),
                );
            if active {
                button = button.child(icon(
                    if self.sort.descending {
                        "ArrowDownward"
                    } else {
                        "ArrowUpward"
                    },
                    13.,
                    ink,
                ));
            }
            header = header.child(button.on_hover(self.track_hover(&id, cx)).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(HostsTabEvent::SetSort(next_hosts_table_sort(
                        this.sort, column,
                    )));
                }),
            ));
        }
        header.into_any_element()
    }

    /// `TableRunningRows`: what runs on the host of a row, beneath the host's name.
    fn table_running_rows(
        &self,
        key: &str,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let rows = self.session_rows(key, theme, window, cx)?;
        Some(
            div()
                .flex_none()
                .pl(px(TABLE_RUNNING_INSET))
                .pr(px(4.))
                .py(px(2.))
                .border_b_1()
                .border_color(theme.palette.divider)
                .child(rows),
        )
    }

    /// `HostTableRow`: one host as a row; the same clicks, menu and drag as a card.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_row(
        &self,
        key: &str,
        host: &ManagedHost,
        row: &HostsTableRow,
        rect: Rect,
        ring: bool,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let columns = table_columns(rect.width);
        let selected = self.selection.keys.contains(key);
        let live = self.live.get(key).copied();
        let open = live.is_some_and(|live| live.connected + live.connecting > 0);
        let title: SharedString = row.name.clone().into();
        let color = host
            .metadata()
            .and_then(|metadata| metadata.color.as_deref())
            .and_then(try_hex);
        let group: SharedString = format!("hosts-tab-host-{key}").into();
        let kind = HOST_KIND_LABELS
            .iter()
            .find(|(kind, _)| *kind == row.kind)
            .map_or("", |(_, text)| *text);
        let toggle_key = key.to_string();
        let line = self
            .host_gestures(
                row_line(
                    ElementId::Name(format!("hosts-tab-row-{key}").into()),
                    &group,
                    selected,
                    theme,
                ),
                key,
                true,
                cx,
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w(px(columns[0]))
                    .child(
                        select_mark(
                            ElementId::Name(format!("hosts-tab-select-{key}").into()),
                            selected,
                            false,
                            theme,
                        )
                        // Neither the row beneath nor a drag of it starts from the box.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.selection.toggle(&toggle_key);
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .w(px(columns[1]))
                    .pr(px(12.))
                    .child(table_icon(
                        self.host_glyph(host, 16., color.unwrap_or(p.text.secondary)),
                        live_dot(live),
                        theme,
                    ))
                    .child(
                        div().flex_initial().min_w_0().child(
                            host_name(title.clone())
                                .size(13.)
                                .weight(450.)
                                .tracking(-0.1)
                                .line_height(19.5)
                                .color(p.sidebar_ink),
                        ),
                    )
                    .children(self.environment_mark(key, window, cx)),
            )
            .child(if self.kept_of(key).is_some() {
                // What its servers have to say follows where it lives.
                div()
                    .flex_none()
                    .w(px(columns[2]))
                    .pr(px(12.))
                    .overflow_hidden()
                    .child(self.running_line(
                        key,
                        cell_text(row.address.clone(), p.text.secondary),
                        None,
                        &group,
                        theme,
                        cx,
                    ))
            } else {
                cell(row.address.clone(), columns[2], theme)
            })
            .child(cell(row.folder.clone(), columns[3], theme))
            .child(cell(row.via.clone(), columns[4], theme))
            .child(cell(kind, columns[5], theme))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(ROW_GAP))
                    .w(px(columns[6]))
                    .child(div().flex_1().min_w_0().overflow_hidden().child(cell_text(
                        last_used_label(row, live, self.now),
                        if !open {
                            p.text.secondary
                        } else if theme.mode.is_dark() {
                            p.success.main
                        } else {
                            p.success.dark
                        },
                    )))
                    .children(self.running_actions(key, &group, "New session", cx))
                    .child(self.menu_handle(key, &title, &group, 15., 4., cx)),
            )
            .when(ring, |el| el.child(row_ring(theme)));
        place(div(), &rect)
            .flex()
            .flex_col()
            .when(self.dragged(key), |el| el.opacity(0.4))
            .child(line)
            .children(self.table_running_rows(key, theme, window, cx))
            .into_any_element()
    }

    /// `RunTableRow`: a row of the table for what is no saved host but has things running
    /// all the same.
    pub(super) fn run_row(
        &self,
        item: &RunItem,
        rect: Rect,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let key = item.key.as_str();
        let columns = table_columns(rect.width);
        let group: SharedString = format!("hosts-tab-host-{key}").into();
        let live_tabs = self
            .sessions
            .by_key
            .get(key)
            .map_or(0, |sessions| sessions.live_tabs);
        let line = self
            .run_gestures(
                row_line(
                    ElementId::Name(format!("hosts-tab-row-{key}").into()),
                    &group,
                    false,
                    theme,
                ),
                key,
                cx,
            )
            .child(div().flex_none().w(px(columns[0])))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .w(px(columns[1]))
                    .pr(px(12.))
                    .child(table_icon(
                        icon(item.glyph, 16., item.color.unwrap_or(p.text.secondary)),
                        (live_tabs > 0).then_some(LiveDot::Connected),
                        theme,
                    ))
                    .child(
                        div().flex_initial().min_w_0().child(
                            host_name(item.title.clone())
                                .size(13.)
                                .weight(450.)
                                .tracking(-0.1)
                                .line_height(19.5)
                                .color(p.sidebar_ink),
                        ),
                    )
                    .children(self.environment_mark(key, window, cx)),
            )
            // Where it lives takes the columns a host fills with its address, folder, way
            // in and kind; what its servers have to say follows it there.
            .child(
                div()
                    .flex_none()
                    .w(px(columns[2..6].iter().sum()))
                    .pr(px(12.))
                    .overflow_hidden()
                    .child(self.running_line(
                        key,
                        cell_text(item.subtitle, p.text.secondary),
                        self.save_link(item, theme, cx),
                        &group,
                        theme,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_end()
                    .gap(px(ROW_GAP))
                    .w(px(columns[6]))
                    .children(self.running_actions(key, &group, item.plain_label, cx))
                    .child(self.menu_handle(key, &item.title, &group, 15., 4., cx)),
            )
            .when(self.run_line_keyed(key, window), |el| {
                el.child(row_ring(theme))
            });
        place(div(), &rect)
            .flex()
            .flex_col()
            .child(line)
            .children(self.table_running_rows(key, theme, window, cx))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::hosts_tab::layout::{HostItem, ListShape, SectionItems, lay_out};

    fn laid_out(cards: bool) -> ListLayout {
        lay_out(&ListShape {
            cards,
            width: 1039.,
            local_rows: None,
            sections: vec![SectionItems {
                key: "folder:lab".into(),
                headless: false,
                hosts: vec![HostItem {
                    key: "a".into(),
                    rows: 2,
                }],
            }],
            sorted: Vec::new(),
            ..ListShape::default()
        })
    }

    #[test]
    fn the_sessions_of_a_host_are_listed_at_its_card_or_at_the_name_in_its_row() {
        // A card that lists two rows: the list belongs to its line, not to the rows.
        let cards = laid_out(true);
        let card = cards.host("a").expect("placed").rect;
        assert!(card.height > HOST_CARD_HEIGHT);
        assert_eq!(
            name_box(&cards, card),
            Rect {
                height: HOST_CARD_HEIGHT,
                ..card
            }
        );
        // A row of the table is as wide as the list: the name is its second column.
        let table = laid_out(false);
        let row = table.host("a").expect("placed").rect;
        let columns = table_columns(table.width);
        assert_eq!(
            name_box(&table, row),
            Rect {
                left: columns[0],
                top: row.top,
                width: columns[1],
                height: TABLE_ROW_HEIGHT,
            }
        );
    }
}
