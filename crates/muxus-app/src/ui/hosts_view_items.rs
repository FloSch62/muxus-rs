//! What the hosts tab is made of (`components/hosts/HostCard.tsx` and the
//! pieces of `HostsViewImpl.tsx`): a host as a card or a table row, the kind
//! chips, the layout toggle, a folder's heading and the table's header.

use std::rc::Rc;

use muxus_app::features::host_icons::managed_host_icon_name;
use muxus_app::features::hosts_tab::sections::{HostSection, HostSectionKind};
use muxus_app::features::hosts_tab::sort::{
    HOSTS_TABLE_COLUMNS, HostsTableSort, hosts_table_column_label, next_hosts_table_sort,
};
use muxus_app::features::hosts_tab::table::{HostsTableRow, format_last_used, host_kind_label};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::managed::{managed_host_address, managed_host_display_name};
use muxus_app::sidebar::folder_icons::folder_icon_name;
use muxus_app::sidebar::live_counts::LiveCounts;
use muxus_store::prefs::state::FolderStyle;
use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::{Checkbox, IconButton, Tooltip};

use crate::ui::hosts_view::{
    HostsView, PaintedBoxes, activate_on_click, draggable, menu_on_right_click,
    open_on_middle_click, probe,
};

pub(crate) const TABLE_ROW_HEIGHT: f32 = 32.;
const HOST_CARD_HEIGHT: f32 = 52.;

/// `TABLE_COLUMNS`: `36px minmax(160px, 1.3fr) minmax(200px, 2fr)
/// minmax(120px, 1fr) minmax(90px, 0.8fr) 84px 112px` over `width`.
pub(crate) fn table_columns(width: f32) -> [f32; 7] {
    let flexible = [(160., 1.3), (200., 2.), (120., 1.), (90., 0.8)];
    let fractions: f32 = flexible.iter().map(|(_, fr)| fr).sum();
    let free = (width - 36. - 84. - 112.).max(0.);
    let track = |index: usize| {
        let (min, fr): (f32, f32) = flexible[index];
        (free * fr / fractions).max(min)
    };
    [36., track(0), track(1), track(2), track(3), 84., 112.]
}

/// One host, as it is listed.
pub(crate) struct HostItem {
    pub key: String,
    pub host: ManagedHost,
    pub live: Option<LiveCounts>,
    pub selected: bool,
    /// The list has the keyboard and this is its tab stop.
    pub focused: bool,
    pub dragging: bool,
}

impl HostItem {
    fn color(&self) -> Option<Hsla> {
        self.host
            .metadata()
            .and_then(|metadata| metadata.color.as_deref())
            .and_then(try_hex)
    }

    fn open(&self) -> (u32, u32) {
        self.live
            .map_or((0, 0), |live| (live.connected, live.connecting))
    }

    /// The listeners a card and a row share: the clicks, the menu and the drag.
    fn interactive(&self, element: Stateful<Div>, cx: &mut Context<HostsView>) -> Stateful<Div> {
        let element = element
            .cursor_pointer()
            .on_click(activate_on_click(self.host.clone(), cx))
            .on_mouse_down(
                MouseButton::Middle,
                open_on_middle_click(self.host.clone(), cx),
            )
            .on_mouse_down(
                MouseButton::Right,
                menu_on_right_click(self.host.clone(), cx),
            );
        draggable(element, self.key.clone(), cx)
    }

    fn menu_button(&self, id: String, size: f32, cx: &mut Context<HostsView>) -> IconButton {
        let host = self.host.clone();
        IconButton::new(ElementId::Name(id.into()), "MoreVert")
            .icon_size(size)
            .padding(2.)
            .skip_tab()
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                let position = event.mouse_position().unwrap_or_default();
                this.open_menu(&host, position, cx);
            }))
    }

    /// One host as a card: what it is, what it is called and where it lives.
    pub fn card(
        self,
        boxes: &Rc<PaintedBoxes>,
        theme: &Theme,
        cx: &mut Context<HostsView>,
    ) -> AnyElement {
        let p = theme.palette;
        let primary = p.primary.main;
        let title = managed_host_display_name(&self.host).to_string();
        let address = managed_host_address(&self.host);
        let (connected, connecting) = self.open();
        let group: SharedString = format!("host-card-{}", self.key).into();
        let glyph = if self.selected {
            icon("Check", 17., primary)
        } else {
            icon(
                &managed_host_icon_name(&self.host),
                17.,
                self.color().unwrap_or(p.text.secondary),
            )
        };
        let mut badge = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(30.))
            .rounded(px(7.))
            .bg(p.action.hover)
            .child(glyph);
        if connected + connecting > 0 {
            badge = badge.child(live_dot(
                8.,
                if connected > 0 {
                    p.success.main
                } else {
                    p.warning.main
                },
                p.background_paper,
                -2.,
                -2.,
            ));
        }
        let mut name = div().flex().items_center().gap(px(4.)).min_w_0().child(
            label(title)
                .size(13.)
                .weight(500.)
                .tracking(-0.1)
                .color(p.text.primary),
        );
        if connected > 1 {
            name = name.child(
                label(format!("×{connected}"))
                    .size(10.)
                    .color(p.success.main)
                    .no_truncate(),
            );
        }
        let text = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(name)
            .child(
                label(address)
                    .size(11.5)
                    .tracking(-0.1)
                    .color(p.text.secondary),
            );
        let menu = div()
            .flex_none()
            .mr(px(-4.))
            .opacity(0.)
            .group_hover(group.clone(), |style| style.opacity(1.))
            .child(self.menu_button(format!("host-card-menu-{}", self.key), 16., cx));
        let card = div()
            .id(ElementId::Name(format!("host-card-{}", self.key).into()))
            .group(group)
            .relative()
            .flex()
            .items_center()
            .min_w_0()
            .h(px(HOST_CARD_HEIGHT))
            .px(px(10.))
            .gap(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(if self.selected { primary } else { p.divider })
            .bg(if self.selected {
                alpha(primary, 0.1)
            } else {
                p.background_paper
            })
            .when(self.dragging, |card| card.opacity(0.4))
            .hover(move |style| {
                style.border_color(if self.selected {
                    primary
                } else {
                    alpha(primary, 0.6)
                })
            })
            .child(probe(boxes, self.key.clone(), false))
            .child(badge)
            .child(text)
            .child(menu)
            .when(self.focused, |card| card.child(focus_ring(theme, 3., 11.)));
        self.interactive(card, cx).into_any_element()
    }

    /// One host as a table row; the same clicks, menu and drag as a card.
    pub fn table_row(
        self,
        row: &HostsTableRow,
        now: i64,
        columns: &[f32; 7],
        boxes: &Rc<PaintedBoxes>,
        theme: &Theme,
        cx: &mut Context<HostsView>,
    ) -> AnyElement {
        let p = theme.palette;
        let primary = p.primary.main;
        let (connected, connecting) = self.open();
        let open = connected + connecting > 0;
        let group: SharedString = format!("host-row-{}", self.key).into();
        let mut glyph = div().relative().flex().flex_none().child(icon(
            &managed_host_icon_name(&self.host),
            16.,
            self.color().unwrap_or(p.text.secondary),
        ));
        if open {
            glyph = glyph.child(live_dot(
                7.,
                if connected > 0 {
                    p.success.main
                } else {
                    p.warning.main
                },
                p.background_default,
                -3.,
                -2.,
            ));
        }
        let cell = |text: String, width: f32| {
            div()
                .flex_none()
                .min_w_0()
                .w(px(width))
                .pr(px(12.))
                .child(label(text).size(13.).tracking(-0.1).color(p.text.secondary))
        };
        let last_used_color = if !open {
            p.text.secondary
        } else if theme.mode.is_dark() {
            p.success.main
        } else {
            p.success.dark
        };
        let key = self.key.clone();
        let element = div()
            .id(ElementId::Name(format!("host-row-{}", self.key).into()))
            .group(group.clone())
            .relative()
            .flex()
            .items_center()
            .w_full()
            .h(px(TABLE_ROW_HEIGHT))
            .border_b_1()
            .border_color(p.divider)
            .when(self.selected, |row| row.bg(alpha(primary, 0.1)))
            .when(self.dragging, |row| row.opacity(0.4))
            .hover(move |style| {
                style.bg(if self.selected {
                    alpha(primary, 0.14)
                } else {
                    p.action.hover
                })
            })
            .child(probe(boxes, self.key.clone(), false))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w(px(columns[0]))
                    .child(select_toggle(
                        format!("host-row-check-{key}"),
                        self.selected,
                        false,
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle_selected(&key, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .w(px(columns[1]))
                    .pr(px(12.))
                    .child(glyph)
                    .child(
                        label(row.name.clone())
                            .size(13.)
                            .weight(450.)
                            .tracking(-0.1)
                            .color(p.sidebar_ink),
                    ),
            )
            .child(cell(row.address.clone(), columns[2]))
            .child(cell(row.folder.clone(), columns[3]))
            .child(cell(row.via.clone(), columns[4]))
            .child(cell(host_kind_label(row.kind).to_string(), columns[5]))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .min_w_0()
                    .w(px(columns[6]))
                    .child(
                        div().flex_1().min_w_0().pr(px(4.)).child(
                            label(if open {
                                "Open".to_string()
                            } else {
                                format_last_used(row.last_used, now)
                            })
                            .size(13.)
                            .tracking(-0.1)
                            .color(last_used_color),
                        ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mr(px(4.))
                            .opacity(0.)
                            .group_hover(group, |style| style.opacity(1.))
                            .child(self.menu_button(
                                format!("host-row-menu-{}", self.key),
                                15.,
                                cx,
                            )),
                    ),
            )
            .when(self.focused, |row| row.child(focus_ring(theme, 0., 0.)));
        self.interactive(element, cx).into_any_element()
    }
}

/// The dot of a host with open sessions, ringed in the surface it sits on.
fn live_dot(size: f32, color: Hsla, surface: Hsla, right: f32, bottom: f32) -> Div {
    div()
        .absolute()
        .right(px(right - 2.))
        .bottom(px(bottom - 2.))
        .size(px(size + 4.))
        .rounded_full()
        .border_2()
        .border_color(surface)
        .bg(color)
}

/// `&.Mui-focusVisible`: a 2px primary outline, `outset` outside the box.
fn focus_ring(theme: &Theme, outset: f32, radius: f32) -> Div {
    div()
        .absolute()
        .top(px(-outset))
        .left(px(-outset))
        .right(px(-outset))
        .bottom(px(-outset))
        .rounded(px(radius))
        .border_2()
        .border_color(theme.palette.primary.main)
}

fn select_toggle(
    id: String,
    checked: bool,
    partial: bool,
    on_toggle: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    Checkbox::new(ElementId::Name(id.into()), checked)
        .indeterminate(partial && !checked)
        .small()
        .padding(0.)
        .on_click(on_toggle)
        .into_any_element()
}

/// A kind filter: its label and how many hosts are of that kind.
pub(crate) fn kind_chip(
    id: impl Into<SharedString>,
    text: &'static str,
    count: usize,
    checked: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .items_center()
        .h(px(24.))
        .px(px(9.))
        .gap(px(5.))
        .rounded(px(12.))
        .border_1()
        .border_color(p.divider)
        .when(checked, |chip| chip.bg(p.action.selected))
        .cursor_pointer()
        .on_click(on_click)
        .child(
            label(text)
                .size(12.)
                .weight(500.)
                .tracking(-0.1)
                .color(if checked {
                    p.text.primary
                } else {
                    p.text.secondary
                })
                .no_truncate(),
        )
        .child(
            label(count.to_string())
                .size(12.)
                .weight(500.)
                .tracking(-0.1)
                .color(p.text.secondary)
                .tabular_nums()
                .no_truncate(),
        )
        .into_any_element()
}

/// One half of the cards/table toggle.
pub(crate) fn layout_toggle(
    id: &'static str,
    glyph: &'static str,
    text: &'static str,
    checked: bool,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.))
        .h(px(26.))
        .when(checked, |button| button.bg(p.action.selected))
        .cursor_pointer()
        .tooltip(Tooltip::text(text))
        .on_click(on_click)
        .child(icon(
            glyph,
            16.,
            if checked {
                p.text.primary
            } else {
                p.text.secondary
            },
        ))
        .into_any_element()
}

/// A folder's heading: its icon in its color, its path, and how many hosts it shows.
/// `accepting`: dragged hosts are over this folder and would be filed in it.
pub(crate) fn section_heading(
    section: &HostSection,
    count: usize,
    style: Option<&FolderStyle>,
    accepting: bool,
    table: bool,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let glyph = match section.kind {
        HostSectionKind::Folder => {
            folder_icon_name(style.and_then(|style| style.icon.as_deref()), true, false)
        }
        HostSectionKind::File => "DnsOutlined",
    };
    let color = style
        .and_then(|style| style.color.as_deref())
        .and_then(try_hex)
        .unwrap_or(p.text.secondary);
    let heading = div()
        .id(ElementId::Name(
            format!("hosts-section-{}", section.key).into(),
        ))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.))
        .when(accepting, |heading| heading.bg(alpha(p.primary.main, 0.12)))
        .map(|heading| {
            if table {
                heading
                    .h(px(TABLE_ROW_HEIGHT))
                    .px(px(10.))
                    .mt(px(6.))
                    .border_b_1()
                    .border_color(p.divider)
            } else {
                heading.h(px(28.)).px(px(2.)).mb(px(4.)).rounded(px(6.))
            }
        })
        .child(icon(glyph, 16., color))
        .child(
            label(section.label.clone())
                .size(13.)
                .weight(550.)
                .tracking(-0.1)
                .color(p.sidebar_ink),
        )
        .child(
            label(count.to_string())
                .size(11.)
                .color(p.text.secondary)
                .tabular_nums()
                .no_truncate(),
        );
    match &section.tooltip {
        Some(tooltip) => heading
            .tooltip(Tooltip::text(tooltip.clone()))
            .into_any_element(),
        None => heading.into_any_element(),
    }
}

/// The table's header: select every host shown, and sort by a column.
pub(crate) fn table_header(
    sort: HostsTableSort,
    all_selected: bool,
    some_selected: bool,
    columns: &[f32; 7],
    theme: &Theme,
    cx: &mut Context<HostsView>,
) -> AnyElement {
    let p = theme.palette;
    let mut header = div()
        .flex()
        .flex_none()
        .items_center()
        .h(px(TABLE_ROW_HEIGHT))
        .bg(p.background_default)
        .border_b_1()
        .border_color(p.divider)
        .child(
            div()
                .flex()
                .flex_none()
                .justify_center()
                .w(px(columns[0]))
                .child(select_toggle(
                    "hosts-check-all".into(),
                    all_selected,
                    some_selected && !all_selected,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_all(cx);
                    }),
                )),
        );
    for (index, column) in HOSTS_TABLE_COLUMNS.into_iter().enumerate() {
        let active = sort.column == Some(column);
        let ink = if active {
            p.text.primary
        } else {
            p.text.secondary
        };
        header = header.child(
            div()
                .id(ElementId::Name(
                    format!("hosts-sort-{}", hosts_table_column_label(column)).into(),
                ))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(4.))
                .h_full()
                .pr(px(12.))
                .w(px(columns[index + 1]))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.sort_by(next_hosts_table_sort(sort, column), cx);
                }))
                .child(
                    label(hosts_table_column_label(column))
                        .size(12.)
                        .weight(550.)
                        .tracking(-0.1)
                        .color(ink),
                )
                .when(active, |cell| {
                    cell.child(icon(
                        if sort.descending {
                            "ArrowDownward"
                        } else {
                            "ArrowUpward"
                        },
                        13.,
                        ink,
                    ))
                }),
        );
    }
    header.into_any_element()
}

/// What an empty folder says while hosts are in the air.
pub(crate) struct DropHint {
    pub accepting: bool,
}

impl DropHint {
    pub fn render(self, theme: &Theme) -> AnyElement {
        let p = theme.palette;
        let primary = p.primary.main;
        div()
            .flex()
            .items_center()
            .justify_center()
            .h(px(36.))
            .rounded(px(8.))
            .border_1()
            .border_dashed()
            .border_color(if self.accepting { primary } else { p.divider })
            .when(self.accepting, |hint| hint.bg(alpha(primary, 0.08)))
            .child(
                label("Drop here")
                    .size(12.)
                    .color(if self.accepting {
                        primary
                    } else {
                        p.text.secondary
                    })
                    .no_truncate(),
            )
            .into_any_element()
    }
}
