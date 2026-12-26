//! The buttons at the end of a pane's own row of tabs, and the lists the rows open
//! (`components/TabPaneActions.tsx`): a new tab, the list of every tab of the row, the splits,
//! how the window's tabs are arranged, the pane filling the window, and the pane's menu.

use muxus_app::keymap::hints::chord_label;
use muxus_app::state::session_actions::open_empty_tab;
use muxus_app::state::tab_groups::tabs_in_strip;
use muxus_app::state::tab_strip::{list_icon, tab_status_label};
use muxus_app::state::tab_titles::{running_tab_folder, tab_title};
use muxus_app::state::tab_views::view_of_pane;
use muxus_app::state::tabs::{TabArrangement, TerminalTab};
use muxus_app::state::workspace_layout::{PaneDirection, PaneNode};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    ClickEvent, Context, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Transformation, Window, div, px, size,
};
use muxus_ui::icon::icon;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::{AnchorBounds, IconButton};

use crate::ui::shell::{AppShell, ShellMenu};
use crate::ui::strip::{
    ACTION_SIZE, ActionsRow, RowContext, SMALL_BUTTON, StripMenu, click_position, glyph_icon,
    svg_pin,
};

/// The ways the window's tabs are arranged (`LAYOUTS` of `TabPaneActions.tsx`).
const ARRANGEMENTS: [(TabArrangement, &str, &str); 3] = [
    (TabArrangement::Tabs, "Tabs", "TabOutlined"),
    (
        TabArrangement::Columns,
        "Tile tabs vertically",
        "ViewColumnOutlined",
    ),
    (
        TabArrangement::Rows,
        "Tile tabs horizontally",
        "TableRowsOutlined",
    ),
];

impl AppShell {
    /// `TabPaneActions`: the buttons at the end of a pane's own row. A row of 560px or less
    /// keeps the splits, the arrangement and the zoom in "More pane actions".
    pub(crate) fn render_row_actions(
        &mut self,
        ctx: &RowContext,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> ActionsRow {
        let p = theme.palette;
        let pane = &ctx.pane_id;
        let id = |name: &str| ElementId::Name(format!("{name}-{pane}").into());
        let can_close_pane = matches!(self.tabs.root, PaneNode::Split(_));
        let mut row = ActionsRow::new(theme).button(
            IconButton::new(id("new-tab"), "Add")
                .tooltip(self.chord_tooltip("New tab", "tab.new"))
                .on_click(cx.listener({
                    let pane = pane.clone();
                    move |this, _, _, cx| {
                        open_empty_tab(&mut this.tabs, Some(&pane));
                        this.tabs_changed(cx);
                    }
                })),
            SMALL_BUTTON,
        );
        if ctx.tab_count > 1 {
            let anchor = AnchorBounds::default();
            row = row.button(
                IconButton::new(id("all-tabs"), "KeyboardArrowDown")
                    .ink(if ctx.overflow {
                        p.text.primary
                    } else {
                        p.text.secondary
                    })
                    .tooltip(format!("Show all {} tabs", ctx.tab_count))
                    .track_bounds(&anchor)
                    .on_click(cx.listener({
                        let (pane, anchor) = (pane.clone(), anchor.clone());
                        move |this, event: &ClickEvent, _, cx| {
                            let position =
                                menu::below(&anchor).unwrap_or_else(|| click_position(event));
                            this.menu = Some(ShellMenu::AllTabs {
                                pane_id: pane.clone(),
                                position,
                            });
                            cx.notify();
                        }
                    })),
                SMALL_BUTTON,
            );
        }
        row = row.divider(theme);
        if ctx.compact {
            row = row.button(
                IconButton::new(id("pane-more"), "MoreHoriz")
                    .tooltip("More pane actions")
                    .on_click(cx.listener({
                        let pane = pane.clone();
                        move |this, event: &ClickEvent, _, cx| {
                            this.menu = Some(ShellMenu::Pane {
                                pane_id: pane.clone(),
                                position: click_position(event),
                            });
                            cx.notify();
                        }
                    })),
                SMALL_BUTTON,
            );
        } else {
            for (name, glyph, label, direction, command) in [
                (
                    "split-right",
                    "VerticalSplitOutlined",
                    "Split right",
                    PaneDirection::Right,
                    "pane.split.right",
                ),
                (
                    "split-down",
                    "HorizontalSplitOutlined",
                    "Split down",
                    PaneDirection::Down,
                    "pane.split.down",
                ),
            ] {
                row = row.button(
                    IconButton::new(id(name), glyph)
                        .icon_size(17.)
                        .tooltip(self.chord_tooltip(label, command))
                        .on_click(cx.listener({
                            let pane = pane.clone();
                            move |this, _, _, cx| this.split_pane(&pane, direction, cx)
                        })),
                    ACTION_SIZE,
                );
            }
            let anchor = AnchorBounds::default();
            row = row.button(
                IconButton::new(id("arrange-tabs"), "ViewQuiltOutlined")
                    .icon_size(17.)
                    .tooltip("Arrange tabs")
                    .track_bounds(&anchor)
                    .on_click(cx.listener({
                        let anchor = anchor.clone();
                        move |this, event: &ClickEvent, _, cx| {
                            let position =
                                menu::below(&anchor).unwrap_or_else(|| click_position(event));
                            this.menu = Some(ShellMenu::Strip(StripMenu::Arrange { position }));
                            cx.notify();
                        }
                    })),
                ACTION_SIZE,
            );
            if can_close_pane {
                let zoomed = ctx.zoomed;
                let label = if zoomed {
                    "Restore panes"
                } else {
                    "Maximize pane"
                };
                row = row.button(
                    IconButton::new(
                        id("zoom"),
                        if zoomed {
                            "CloseFullscreenOutlined"
                        } else {
                            "OpenInFullOutlined"
                        },
                    )
                    .icon_size(15.)
                    .ink(if zoomed {
                        p.primary.main
                    } else {
                        p.action.active
                    })
                    .tooltip(self.chord_tooltip(label, "pane.zoom"))
                    .on_click(cx.listener({
                        let pane = pane.clone();
                        move |this, _, _, cx| {
                            this.tabs.toggle_zoom(Some(&pane));
                            this.tabs_changed(cx);
                        }
                    })),
                    25.,
                );
            }
        }
        if can_close_pane {
            row = row
                .button(
                    IconButton::new(id("close-pane"), "Close")
                        .icon_size(16.)
                        .tooltip(self.chord_tooltip("Close pane", "pane.close"))
                        .on_click(cx.listener({
                            let pane = pane.clone();
                            move |this, _, window, cx| this.request_close_pane(&pane, window, cx)
                        })),
                    26.,
                )
                .gap(4.);
        }
        row
    }

    /// The ways to arrange the window's tabs, the current one checked; for both menus that
    /// offer them (`layoutItems`).
    fn arrangement_items(&self, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let theme = *cx.theme();
        let can_close_pane = matches!(self.tabs.root, PaneNode::Split(_));
        let tiling = self.tabs.tiling;
        let one_pane_of_tabs = tiling.is_none() && (!can_close_pane || self.tabs.tabs.len() < 2);
        ARRANGEMENTS
            .into_iter()
            .map(|(arrangement, label, glyph)| {
                let current = arrangement.tiling() == tiling;
                MenuItem::new(ElementId::Name(format!("arrange-{label}").into()), label)
                    .icon(glyph)
                    .disabled(arrangement == TabArrangement::Tabs && one_pane_of_tabs)
                    .trailing(
                        div()
                            .flex()
                            .flex_none()
                            .when(current, |check| {
                                check.ml(px(8.)).child(icon(
                                    "Check",
                                    18.,
                                    theme.palette.text.primary,
                                ))
                            })
                            .into_any_element(),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.tabs.arrange_tabs(arrangement);
                        this.tabs_changed(cx);
                    }))
            })
            .collect()
    }

    /// "Arrange tabs": the menu of the button at the end of a pane's own row.
    pub(crate) fn arrange_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        menu::paper(&theme).children(self.arrangement_items(cx))
    }

    /// The menu of a pane: of a right click on its row of tabs, and of "More pane actions".
    pub fn pane_menu(&mut self, pane_id: &str, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let can_close = matches!(self.tabs.root, PaneNode::Split(_));
        let zoomed = self.tabs.zoomed_pane_id.as_deref() == Some(pane_id);
        let overrides = self.keybinding_overrides();
        let chord = |command: &str| chord_label(command, &overrides);
        let ink = theme.palette.action.active;
        let mut paper = menu::paper(&theme);
        for (label, glyph, direction, command) in [
            (
                "Split right",
                "VerticalSplitOutlined",
                PaneDirection::Right,
                "pane.split.right",
            ),
            (
                "Split down",
                "HorizontalSplitOutlined",
                PaneDirection::Down,
                "pane.split.down",
            ),
            (
                "Split left",
                "VerticalSplitOutlined",
                PaneDirection::Left,
                "pane.split.left",
            ),
            (
                "Split up",
                "HorizontalSplitOutlined",
                PaneDirection::Up,
                "pane.split.up",
            ),
        ] {
            let pane = pane_id.to_string();
            // Split left and up mirror the drawings of right and down.
            let mirror = match direction {
                PaneDirection::Left => Some(size(-1., 1.)),
                PaneDirection::Up => Some(size(1., -1.)),
                _ => None,
            };
            let item = MenuItem::new(ElementId::Name(format!("pane-{label}").into()), label);
            let item = match mirror {
                Some(scale) => item.leading(
                    icon(glyph, menu::ICON_SIZE, ink)
                        .with_transformation(Transformation::scale(scale)),
                ),
                None => item.icon(glyph),
            };
            paper = paper.child(item.chord(chord(command)).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.menu = None;
                    this.split_pane(&pane, direction, cx);
                },
            )));
        }
        let (zoom_pane, close_pane) = (pane_id.to_string(), pane_id.to_string());
        paper
            .child(menu_divider(&theme))
            .child(
                MenuItem::new(
                    "pane-zoom",
                    if zoomed {
                        "Restore panes"
                    } else {
                        "Maximize pane"
                    },
                )
                .icon(if zoomed {
                    "CloseFullscreenOutlined"
                } else {
                    "OpenInFullOutlined"
                })
                .chord(chord("pane.zoom"))
                .disabled(!can_close)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.tabs.toggle_zoom(Some(&zoom_pane));
                    this.tabs_changed(cx);
                })),
            )
            .child(
                MenuItem::new("pane-even-out", "Even out panes")
                    .icon("GridViewOutlined")
                    .disabled(!can_close)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = None;
                        this.tabs.equalize_panes();
                        this.tabs_changed(cx);
                    })),
            )
            .children(self.arrangement_items(cx))
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("pane-close", "Close pane")
                    .icon("Close")
                    .chord(chord("pane.close"))
                    .disabled(!can_close)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.menu = None;
                        this.request_close_pane(&close_pane, window, cx);
                    })),
            )
    }

    /// `AllTabsMenu`: every tab of a row, for the ones that do not fit in it. The row is the
    /// one `pane_id` stands in: its tab view with the one shared strip, else the pane.
    pub fn all_tabs_menu(&mut self, pane_id: &str, window: &Window, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let active = self.active_tab_of(pane_id);
        let shared = self
            .tabs
            .is_grouped()
            .then(|| view_of_pane(&self.tabs.tab_views, pane_id))
            .flatten();
        let tabs: Vec<TerminalTab> = match shared {
            Some(view) => tabs_in_strip(&view.groups, &self.tabs.tabs, self.tabs.group_headers)
                .into_iter()
                .cloned()
                .collect(),
            None => self.tabs.pane_tabs(pane_id).into_iter().cloned().collect(),
        };
        // `maxHeight: min(460px, calc(100vh - 48px))`; the list scrolls inside.
        let viewport = muxus_ui::zoom::unzoom(window.viewport_size().height);
        let max_height = (viewport - 48.).min(460.) - 2. * menu::LIST_PADDING - 2.;
        let mut items = div()
            .id("all-tabs-items")
            .flex()
            .flex_col()
            .max_h(px(max_height.max(48.)))
            .overflow_y_scroll();
        for tab in tabs {
            let id = tab.id.clone();
            let is_active = active.as_deref() == Some(tab.id.as_str());
            let unread = self.tabs.unread_output_ids.contains(&tab.id);
            let ink = if unread {
                p.info.main
            } else if is_active {
                p.primary.main
            } else {
                p.action.active
            };
            let glyph = list_icon(&tab, &self.catalog.ssh.hosts, &self.catalog.profiles);
            let badge = self
                .program_status_badge(&tab.id, &theme)
                .map(|badge| div().ml(px(8.)).child(badge));
            let pin = tab
                .pinned
                .then(|| div().ml(px(8.)).child(svg_pin(14., p.text.primary)));
            let check =
                is_active.then(|| div().ml(px(4.)).child(icon("Check", 18., p.text.primary)));
            items = items.child(
                MenuItem::new(
                    ElementId::Name(format!("all-tabs-{}", tab.id).into()),
                    tab_title(&tab).to_owned(),
                )
                // The folder tells the terminals of one host apart.
                .secondary(running_tab_folder(&tab).unwrap_or_else(|| tab_status_label(&tab)))
                // The icon's column, 28px as the theme sets it, and the row's 8px gap.
                .leading(div().flex().min_w(px(36.)).child(glyph_icon(
                    &glyph,
                    muxus_ui::icon::SMALL,
                    ink,
                    &theme,
                )))
                .selected(is_active)
                .trailing(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .children(badge)
                        .children(pin)
                        .children(check)
                        .into_any_element(),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.menu = None;
                    this.show_tab(&id, window, cx);
                })),
            );
        }
        menu::paper(&theme).w(px(320.)).child(items)
    }
}
