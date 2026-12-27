//! The heading of a pane in a split (`PaneHeading` in `components/GroupControls.tsx`): the
//! bar on top of each pane of a layout, with what the pane holds and the pane's own actions.

use muxus_app::state::pane_actions::{choose_pane, close_button_label, group_name, member_name};
use muxus_app::state::pane_canvas::HEADING_HEIGHT;
use muxus_app::state::tab_groups::TabLabel;
use muxus_app::state::tab_titles::tab_title_hint;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_app::state::window_prefs::kept_tab_close_action;
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
use muxus_ui::color::{mix_srgb, try_hex};
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, ClickEvent, Context, CursorStyle, ElementId, InteractiveElement,
    IntoElement, MouseButton, MouseMoveEvent, ParentElement, Render, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::ActiveTheme;
use muxus_ui::theme::tab_style::{layout_accent, tab_ink};
use muxus_ui::widgets::focus::KeepFocus;
use muxus_ui::widgets::{IconButton, Tooltip};

use crate::ui::canvas::heading_group;
use crate::ui::shell::AppShell;
use crate::ui::strip::{DraggedTab, glyph_asset};

/// A heading this narrow keeps its pane's name and the close button only (the container
/// query of `PaneHeading`).
const SLIVER_WIDTH: f32 = 200.;
/// What the name of the pane says when the pointer rests on it.
const HEADING_HINT: &str = "Drag to move this pane or drop it on the sidebar to remove it from the split. Double-click to maximize.";

/// The drag image of a pane taken by its heading: the pane's icon and name.
struct DraggedHeading(DraggedTab);

impl Render for DraggedHeading {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(HEADING_HEIGHT))
            .px(px(10.))
            .rounded(px(6.))
            .bg(p.sidebar)
            .border_1()
            .border_color(p.sidebar_edge)
            .opacity(0.9)
            .child(icon(self.0.icon, 15., p.text.secondary))
            .child(
                div()
                    .ui_font(13., 500.)
                    .text_color(p.text.primary)
                    .child(self.0.title.clone()),
            )
    }
}

impl AppShell {
    /// `PaneHeading`. `label` is the tab's label in the strip, whose layout gives the heading
    /// in focus its tint; `width` is the width of the heading in CSS pixels at the last paint.
    pub(crate) fn render_pane_heading(
        &mut self,
        tab: &TerminalTab,
        label_of_tab: Option<&TabLabel>,
        width: f32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let headers = self.tabs.group_headers;
        // In a group the label in the strip wears the host's color, once for all its panes.
        let color = if headers || tab.status == TabStatus::Closed {
            None
        } else {
            tab.color.as_deref().and_then(try_hex)
        };
        let title = if headers {
            member_name(tab, None)
        } else {
            tab_title_hint(tab)
        };
        let added_to = tab
            .new_pane
            .as_ref()
            .and_then(|pane| self.tabs.tab(&pane.source));
        let owner = if tab.profile.is_some()
            && (headers || tab.auto_title.is_some() || tab.new_pane.is_some())
        {
            group_name(added_to.unwrap_or(tab))
        } else {
            String::new()
        };
        let owner = if owner == title { String::new() } else { owner };
        let close_label =
            close_button_label(tab, kept_tab_close_action(&self.prefs), &self.tabs.tabs);
        let focused = self.tabs.active_id.as_deref() == Some(tab.id.as_str());
        let ink = if focused {
            p.text.primary
        } else {
            p.text.secondary
        };
        let layout = label_of_tab
            .and_then(|label| label.tile.as_ref())
            .map_or(0, |tile| tile.index);
        let background = if focused {
            mix_srgb(layout_accent(&theme, layout), 0.09, p.sidebar)
        } else {
            p.sidebar
        };
        // A sliver of a pane keeps its name and its close button.
        let sliver = width > 0. && width <= SLIVER_WIDTH;
        let group = heading_group(&tab.id);
        // `TabMark`: under a group's name the icon says what the pane holds.
        let glyph = self.tab_glyph(tab, headers);
        // The buttons show while the pointer is over the heading, and while the pane is in the
        // air by it (`TabMotion::holds`). A press on one is the button's alone: it neither
        // drags the pane nor counts as a click on the heading.
        let held = self.tab_motion.heading && self.tab_motion.holds(&tab.id);
        let reveal = |name: &str, button: IconButton| {
            let group = group.clone();
            let selector = format!("pane-{name}-{}", tab.id);
            div()
                .id(ElementId::Name(
                    format!("pane-{name}-slot-{}", tab.id).into(),
                ))
                .debug_selector(|| selector)
                .flex_none()
                .opacity(if held { 1. } else { 0. })
                .group_hover(group, |style| style.opacity(1.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(button)
        };
        let button_id = |name: &str| ElementId::Name(format!("pane-{name}-{}", tab.id).into());

        let mut heading = div()
            .id(ElementId::Name(format!("pane-heading-{}", tab.id).into()))
            .debug_selector(|| format!("pane-heading-{}", tab.id))
            .group(group.clone())
            .h(px(HEADING_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(4.))
            .bg(background)
            .border_b_1()
            .border_color(p.divider)
            .text_color(ink)
            .cursor(CursorStyle::OpenHand)
            // There is no menu here: a right click leaves the keyboard where it is.
            .keep_focus_on_secondary_press()
            .child(self.tab_mark(
                &tab.id,
                &glyph,
                15.,
                color.map_or(ink, |color| tab_ink(&theme, color)),
                &theme,
            ))
            .child(
                div()
                    .id(ElementId::Name(
                        format!("pane-heading-name-{}", tab.id).into(),
                    ))
                    .min_w_0()
                    .tooltip(Tooltip::text(HEADING_HINT))
                    .child(
                        label(title.clone())
                            .size(13.)
                            .weight(if focused { 600. } else { 500. })
                            .line_height(16.)
                            .tracking(-0.1)
                            .color(ink),
                    ),
            )
            .child(
                div().flex_1().min_w_0().child(
                    label(owner)
                        .size(12.)
                        .weight(450.)
                        .line_height(16.)
                        .tracking(-0.1)
                        // Chrome draws this line half a pixel lower than its layout says:
                        // the smaller text beside the title keeps its odd half pixel of leading.
                        .nudge(0.5)
                        .color(p.text.secondary),
                ),
            );

        if !sliver {
            // What the pane shows puts its own actions here, apart from the pane's.
            let actions = self.render_pane_actions(tab, cx);
            if !actions.is_empty() {
                heading = heading.child(
                    div()
                        .id(ElementId::Name(format!("pane-actions-{}", tab.id).into()))
                        .debug_selector(|| format!("pane-actions-{}", tab.id))
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        // A press on one of them is neither a press on the heading nor the
                        // start of a drag.
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .children(actions)
                        .child(div().w(px(1.)).h(px(14.)).ml(px(2.)).bg(p.divider)),
                );
            }
            if tab.profile.is_some() && tab.tool != Some(PaneTool::New) {
                let id = tab.id.clone();
                // The sign of a pane still to be filled, as its own tab wears it.
                heading = heading.child(reveal(
                    "add",
                    IconButton::new(button_id("add"), "Add")
                        .icon_size(16.)
                        .tooltip("Add pane beside this one")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            choose_pane(&mut this.tabs, Some(&id), PaneDirection::Right);
                            this.tabs_changed(cx);
                        })),
                ));
            }
            // A heading is drawn only while several panes share the screen, so one can
            // always leave.
            let id = tab.id.clone();
            heading = heading.child(reveal(
                "hide",
                IconButton::new(button_id("hide"), "VisibilityOffOutlined")
                    .icon_size(15.)
                    .tooltip("Remove from this split and keep the tab open")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.tabs.hide_panes(&[id.as_str()]) {
                            this.tabs_changed(cx);
                        }
                    })),
            ));
            let (id, pane_id) = (tab.id.clone(), tab.pane_id.clone());
            heading = heading.child(reveal(
                "maximize",
                IconButton::new(button_id("maximize"), "OpenInFullOutlined")
                    .icon_size(14.)
                    .tooltip("Maximize pane")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.tabs.toggle_zoom(Some(&pane_id)) {
                            this.tabs_changed(cx);
                        }
                        this.focus_tab_content(&id, window, cx);
                    })),
            ));
        }
        let id = tab.id.clone();
        heading = heading.child(reveal(
            "close",
            IconButton::new(button_id("close"), "Close")
                .icon_size(15.)
                .tooltip(close_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.request_close_tab_terminal(&id, window, cx);
                })),
        ));

        let (id, pane_id) = (tab.id.clone(), tab.pane_id.clone());
        let dragged = DraggedTab {
            tab_id: tab.id.clone(),
            title: title.into(),
            icon: glyph_asset(&glyph),
        };
        let shell = cx.entity().downgrade();
        let (pointed, still_pointed) = (tab.id.clone(), tab.id.clone());
        heading
            // `tabLinksSx`: the pane's tab in its row of tabs and the pane's sheet are
            // outlined while the pointer is here. A hover group reaches no further than what
            // the element that names it holds, so the row and the canvas read it from the
            // strip's state.
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if this.strip.hover(&pointed, *over) {
                    cx.notify();
                }
            }))
            // Coming from the tab itself in one move, the tab says the pointer left after
            // the heading said it came: the next move over the heading puts that right.
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button.is_none()
                    && !cx.has_active_drag()
                    && this.strip.hover(&still_pointed, true)
                {
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    // A double click fills the tab view with the pane, or gives the others
                    // their room back.
                    if this.tabs.toggle_zoom(Some(&pane_id)) {
                        this.tabs_changed(cx);
                    }
                }
                // A press that did not become a drag has taken the keyboard from the pane
                // all the same.
                this.focus_tab_content(&id, window, cx);
            }))
            // A tab and its pane's heading are handles for the same live view.
            .on_drag(dragged, move |dragged, _, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.heading_drag_started(&dragged.tab_id, cx);
                });
                cx.new(|_| DraggedHeading(dragged.clone()))
            })
            .into_any_element()
    }

    /// The actions of what a pane shows, which stand in the pane's heading apart from the
    /// pane's own (`offerPaneActionSlot` of `components/pane-action-slots.ts`: a tool pane
    /// portals the buttons of its panel's header there). The file browser has some
    /// (`ui::tool_pane`); another view that gets a header of its own returns its buttons
    /// here for its tab (icon buttons with 5px of padding around 15px icons).
    fn render_pane_actions(
        &mut self,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if tab.tool.is_some() {
            self.tool_pane_actions(tab, cx)
        } else {
            Vec::new()
        }
    }
}
