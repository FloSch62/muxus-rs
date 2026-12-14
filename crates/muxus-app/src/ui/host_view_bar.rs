//! The strip between the search box and the hosts (`HostViewBar.tsx`): how they
//! are laid out, and the one control each layout needs: what the flat list is
//! grouped by, or the way back out of the folder the list is narrowed to.

use muxus_app::sidebar::host_views::{
    SidebarHostGrouping, SidebarHostView, host_summary, scope_crumbs,
};
use muxus_ui::gpui_kit::{
    AnyElement, Context, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::tooltip::AnchoredTooltip;
use muxus_ui::widgets::{IconButton, Placement};

use crate::ui::sidebar::{SessionSidebar, SidebarEvent};

const VIEWS: [(SidebarHostView, &str, &str); 3] = [
    (SidebarHostView::Tree, "Folder tree", "AccountTreeOutlined"),
    (SidebarHostView::List, "Flat list", "FormatListBulleted"),
    (
        SidebarHostView::Scope,
        "One folder at a time",
        "KeyboardDoubleArrowRight",
    ),
];

const GROUPINGS: [(SidebarHostGrouping, &str); 3] = [
    (SidebarHostGrouping::Recent, "Recent"),
    (SidebarHostGrouping::Name, "A–Z"),
    (SidebarHostGrouping::Kind, "Kind"),
];

/// Chrome text of the bar: the sidebar's label weight, a size down.
const TEXT_SIZE: f32 = 12.;
const TEXT_WEIGHT: f32 = 450.;

impl SessionSidebar {
    pub(crate) fn host_view_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let lead = match self.host_view {
            SidebarHostView::Tree => div()
                .flex_1()
                .min_w_0()
                .pl(px(2.))
                .child(
                    label(host_summary(self.host_total, self.live.len()))
                        .size(TEXT_SIZE)
                        .weight(TEXT_WEIGHT)
                        .tracking(-0.1)
                        .color(theme.palette.text.secondary),
                )
                .into_any_element(),
            SidebarHostView::List => self.grouping_buttons(theme, cx),
            SidebarHostView::Scope => self.scope_crumbs(theme, cx),
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_h(px(24.))
            .px(px(10.))
            .pt(px(2.))
            .pb(px(6.))
            .child(lead)
            .child(self.view_buttons(theme, cx))
            .child(
                IconButton::new("open-hosts-tab", "GridViewOutlined")
                    .icon_size(15.)
                    .padding(3.)
                    .tooltip("Open the hosts as a tab")
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(SidebarEvent::OpenHostsTab);
                    })),
            )
            .into_any_element()
    }

    fn grouping_buttons(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let mut row = div().flex_1().min_w_0().flex().items_center().gap(px(2.));
        for (grouping, text) in GROUPINGS {
            let checked = grouping == self.host_grouping;
            let mut button = div()
                .id(ElementId::Name(format!("host-grouping-{text}").into()))
                .flex()
                .flex_none()
                .items_center()
                .h(px(22.))
                .px(px(7.))
                .rounded(px(6.))
                .cursor_pointer()
                .ui_font(TEXT_SIZE, TEXT_WEIGHT)
                .whitespace_nowrap()
                .text_color(if checked {
                    p.text.primary
                } else {
                    p.text.secondary
                })
                .hover(move |s| s.text_color(p.text.primary))
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.choose_host_grouping(grouping, cx);
                }));
            if checked {
                button = button.bg(p.action.selected);
            }
            row = row.child(button);
        }
        row.into_any_element()
    }

    fn scope_crumbs(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let path = if self.filtering() {
            ""
        } else {
            self.scope_path.as_str()
        };
        let crumbs = scope_crumbs(path);
        let parent = if crumbs.len() > 1 {
            crumbs[crumbs.len() - 2].path.clone()
        } else {
            String::new()
        };
        let at_top = crumbs.is_empty();
        let up = div().flex().flex_none().mr(px(2.)).child(
            IconButton::new("scope-up", "ChevronLeft")
                .icon_size(17.)
                .padding(1.)
                .disabled(at_top)
                .tooltip(if at_top {
                    ""
                } else {
                    "Up one folder (Backspace)"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_scope_path(parent.clone(), cx);
                })),
        );
        // The deepest folder is the one that has to stay readable: the others keep
        // their width and the last one gives way.
        let mut trail = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap();
        let all = std::iter::once((SharedString::from("All hosts"), String::new())).chain(
            crumbs
                .into_iter()
                .map(|crumb| (SharedString::from(crumb.label), crumb.path)),
        );
        let mut entries: Vec<(SharedString, String)> = all.collect();
        let last = entries.len() - 1;
        for (index, (text, crumb_path)) in entries.drain(..).enumerate() {
            let current = index == last;
            if index > 0 {
                trail = trail.child(
                    div()
                        .flex_none()
                        .px(px(2.))
                        .ui_font(TEXT_SIZE, TEXT_WEIGHT)
                        .text_color(p.text.disabled)
                        .child("/"),
                );
            }
            let mut crumb = div()
                .id(ElementId::Name(format!("scope-crumb-{index}").into()))
                .flex()
                .items_center()
                .h(px(22.))
                .px(px(3.))
                .rounded(px(4.))
                .cursor_pointer()
                .ui_font(TEXT_SIZE, if current { 550. } else { TEXT_WEIGHT })
                .text_color(if current {
                    p.text.primary
                } else {
                    p.text.secondary
                })
                .hover(move |s| s.text_color(p.text.primary))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(text),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_scope_path(crumb_path.clone(), cx);
                }));
            crumb = if current {
                crumb.min_w_0().flex_shrink_1()
            } else {
                crumb.flex_none()
            };
            trail = trail.child(crumb);
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .child(up)
            .child(trail)
            .into_any_element()
    }

    fn view_buttons(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let mut group = div()
            .flex()
            .flex_none()
            .border_1()
            .border_color(p.divider)
            .rounded(px(7.))
            .overflow_hidden();
        for (view, text, icon_name) in VIEWS {
            let checked = view == self.host_view;
            let hover_group: SharedString = format!("host-view-{icon_name}").into();
            let ink = if checked {
                p.text.primary
            } else {
                p.text.secondary
            };
            let mut button = div()
                .id(ElementId::Name(hover_group.clone()))
                .group(hover_group.clone())
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.))
                .h(px(22.))
                .cursor_pointer()
                .child(
                    icon(icon_name, 15., ink)
                        .group_hover(hover_group, move |s| s.text_color(p.text.primary)),
                )
                .anchored_tooltip(text, Placement::Bottom)
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.choose_host_view(view, cx);
                }));
            if checked {
                button = button.bg(p.action.selected);
            }
            group = group.child(button);
        }
        group.into_any_element()
    }
}
