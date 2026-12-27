//! The strip between the search box and the hosts: how they are laid out, and the one
//! control each layout needs — what the flat list is grouped by, or the way back out of the
//! folder the list is narrowed to (`components/sidebar/HostViewBar.tsx`).

use muxus_app::hosts::views::scope_crumbs;
use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView};
use muxus_ui::gpui_kit::{
    AnyElement, ClickEvent, Context, ElementId, FocusHandle, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::{IconButton, Tooltip};

use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent};
use crate::ui::sidebar_stops::bar_stop;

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

/// `hostSummary`: said while the tree is showing.
pub(crate) fn host_summary(total: usize) -> String {
    format!("{total} host{}", if total == 1 { "" } else { "s" })
}

/// Chrome text of the bar: the sidebar's label weight and tracking, a size down.
fn bar_text(text: impl Into<SharedString>, color: Hsla, weight: f32) -> muxus_ui::label::Label {
    label(text)
        .size(12.)
        .weight(weight)
        .tracking(-0.1)
        .line_height(18.)
        .color(color)
}

/// A flat text button of the bar: pressed, it is tinted like a selected row. `focus` is
/// its tab stop.
fn bar_button(
    id: impl Into<ElementId>,
    pressed: bool,
    focus: &FocusHandle,
    theme: &Theme,
) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    let p = theme.palette;
    let mut button = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(22.))
        .px(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(if pressed {
            p.text.primary
        } else {
            p.text.secondary
        })
        .hover(move |s| s.text_color(p.text.primary));
    if pressed {
        button = button.bg(p.action.selected);
    }
    bar_stop(button, focus, 4., theme)
}

impl SessionSidebar {
    /// The folder the bar names: none while a search looks everywhere.
    fn bar_scope_path(&self) -> &str {
        if self.filtering() {
            ""
        } else {
            &self.scope_path
        }
    }

    /// Whether the list is narrowed to a folder there is a way out of.
    pub(crate) fn can_scope_up(&self) -> bool {
        self.host_view == SidebarHostView::Scope && !self.bar_scope_path().is_empty()
    }

    /// Backspace: step out of the folder the list is narrowed to.
    pub(crate) fn scope_up(&mut self, cx: &mut Context<Self>) {
        let crumbs = scope_crumbs(self.bar_scope_path());
        let parent = match crumbs.len() {
            0 | 1 => String::new(),
            count => crumbs[count - 2].path.clone(),
        };
        self.set_scope_path(&parent, cx);
    }

    pub(crate) fn view_bar(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let view = self.host_view;
        let mut bar = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_h(px(24.))
            .px(px(10.))
            .pt(px(2.))
            .pb(px(6.));

        bar = match view {
            SidebarHostView::Tree => bar.child(
                // Half a number is a wrong one: the text is shown whole or not at all.
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(18.))
                    .pl(px(2.))
                    .child(bar_text(
                        host_summary(self.host_total),
                        p.text.secondary,
                        450.,
                    )),
            ),
            SidebarHostView::List => {
                let mut groups = div().flex().flex_1().min_w_0().overflow_hidden();
                for (grouping, text) in GROUPINGS {
                    let checked = grouping == self.host_grouping;
                    let name = format!("host-grouping-{text}");
                    let stop = self.stop(&name, cx);
                    groups = groups.child(
                        bar_button(ElementId::Name(name.into()), checked, &stop, theme)
                            .min_w_0()
                            .child(bar_text(
                                text,
                                if checked {
                                    p.text.primary
                                } else {
                                    p.text.secondary
                                },
                                450.,
                            ))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                this.set_host_grouping(grouping, cx);
                            })),
                    );
                }
                bar.child(groups)
            }
            SidebarHostView::Scope => {
                let crumbs = scope_crumbs(self.bar_scope_path());
                let parent = if crumbs.len() > 1 {
                    crumbs[crumbs.len() - 2].path.clone()
                } else {
                    String::new()
                };
                let at_top = crumbs.is_empty();
                let mut trail = div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .overflow_hidden();
                let mut all = vec![("All hosts".to_string(), String::new())];
                all.extend(crumbs.into_iter().map(|crumb| (crumb.label, crumb.path)));
                let last = all.len() - 1;
                for (index, (text, path)) in all.into_iter().enumerate() {
                    let current = index == last;
                    if index > 0 {
                        trail = trail.child(div().flex_none().px(px(2.)).child(bar_text(
                            "/",
                            p.text.disabled,
                            450.,
                        )));
                    }
                    // The deepest folder is the one that has to stay readable.
                    let name = format!("host-scope-{path}");
                    let stop = self.stop(&name, cx);
                    let mut crumb = bar_stop(
                        div()
                            .id(ElementId::Name(name.into()))
                            .flex()
                            .items_center()
                            .min_w_0()
                            .h(px(22.))
                            .px(px(3.))
                            .rounded(px(4.))
                            .cursor_pointer(),
                        &stop,
                        3.,
                        theme,
                    )
                    .child(bar_text(
                        text,
                        if current {
                            p.text.primary
                        } else {
                            p.text.secondary
                        },
                        if current { 550. } else { 450. },
                    ))
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            this.set_scope_path(&path, cx);
                        },
                    ));
                    if current {
                        crumb = crumb.flex_none();
                    }
                    trail = trail.child(crumb);
                }
                bar.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .child(
                            div().flex_none().mr(px(2.)).child(
                                IconButton::new("host-scope-up", "ChevronLeft")
                                    .icon_size(17.)
                                    .padding(1.)
                                    .disabled(at_top)
                                    .tooltip(if at_top {
                                        ""
                                    } else {
                                        "Up one folder (Backspace)"
                                    })
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.set_scope_path(&parent, cx);
                                    })),
                            ),
                        )
                        .child(trail),
                )
            }
        };

        let active = self.sessions.active.len();
        if active > 0 || self.active_only {
            let only = self.active_only;
            let ink = if only {
                p.text.primary
            } else {
                p.text.secondary
            };
            let stop = self.stop("hosts-active-only", cx);
            let mut button = bar_button("hosts-active-only", only, &stop, theme).gap(px(5.));
            if view != SidebarHostView::Tree {
                button = button.child(icon("FilterAltOutlined", 13., ink));
            }
            bar = bar.child(
                button
                    .child(bar_text(
                        if view == SidebarHostView::Tree {
                            format!("{active} active")
                        } else {
                            active.to_string()
                        },
                        ink,
                        450.,
                    ))
                    .tooltip(Tooltip::text(if only {
                        "Show every host"
                    } else {
                        "Show only where something runs: a Rex or tmux session, or a tab of this window"
                    }))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.toggle_active_only(cx);
                    })),
            );
        }

        let mut layouts = div()
            .flex()
            .flex_none()
            .border_1()
            .border_color(p.divider)
            .rounded(px(7.))
            .overflow_hidden();
        for (entry, text, glyph) in VIEWS {
            let checked = entry == view;
            let name = format!("host-view-{glyph}");
            let stop = self.stop(&name, cx);
            let mut button = bar_stop(
                div()
                    .id(ElementId::Name(name.into()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(26.))
                    .h(px(22.))
                    .cursor_pointer(),
                &stop,
                0.,
                theme,
            )
            .child(icon(
                glyph,
                15.,
                if checked {
                    p.text.primary
                } else {
                    p.text.secondary
                },
            ))
            .tooltip(Tooltip::text(text))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.set_host_view(entry, cx);
            }));
            if checked {
                button = button.bg(p.action.selected);
            }
            layouts = layouts.child(button);
        }
        bar.child(layouts)
            .child(
                div().flex_none().child(
                    IconButton::new("open-hosts-tab", "GridViewOutlined")
                        .icon_size(15.)
                        .padding(3.)
                        .tooltip("Open the hosts as a tab")
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(SidebarEvent::Action(SidebarAction::OpenHostsTab));
                        })),
                ),
            )
            .into_any_element()
    }
}
