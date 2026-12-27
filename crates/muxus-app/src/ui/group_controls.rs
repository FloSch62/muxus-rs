//! The groups of the shared strip and the buttons at the end of its rows
//! (`components/GroupControls.tsx` but for `PaneHeading`, which is `ui::pane_heading`, with the
//! diagram and the group actions of `components/TabPlacement.tsx`): the tabs of a host under
//! its name, what the name and the buttons beside it do, "New", "Pane layout", the splits, and
//! the switch that shows the groups or hides them.

use muxus_app::features::rex::RexPrefs;
use muxus_app::features::rex::actions::ask_end_group_session;
use muxus_app::keymap::hints::chord_label;
use muxus_app::model::SessionProfile;
use muxus_app::state::pane_actions::{
    END_SESSION_ROW, RECONNECT_TO_END, choose_in_tab_view, choose_pane, group_name, is_kept_tab,
    member_name, session_tab,
};
use muxus_app::state::tab_groups::{
    Placement, StripGroup, TabGroup, arrange_panes, compose_groups, groups_in_strip,
};
use muxus_app::state::tab_strip::{
    GROUP_MARGIN, GROUP_PADDING, GroupAction, TabGlyph, group_action_hint, group_actions,
    group_glyph, group_hint, header_sticks, layouts_for, pane_icon, row_actions, split_label,
    sticky_header_max,
};
use muxus_app::state::tab_views::{can_add_tab_view, view_labels};
use muxus_app::state::tabs::{Edge, IdGen, TabArrangement, TerminalTab, tab_view_of};
use muxus_app::state::workspace_layout::{
    PaneDirection, PaneNode, count_panes, flatten_pane_layout,
};
use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, AppContext, BoxShadow, ClickEvent, Context, CursorStyle, Div, ElementId, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point,
    SharedString, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use muxus_ui::host_name::host_name;
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::tab_style::{GroupSurface, group_surface};
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::menu::{self, MenuChoice, MenuItem, menu_divider};
use muxus_ui::widgets::tooltip::Placement as TipPlacement;
use muxus_ui::widgets::typography::{caption, text};
use muxus_ui::widgets::{AnchorBounds, IconButton, Tooltip, bounds_probe};

use crate::ui::shell::{AppShell, ShellMenu};
use crate::ui::strip::{
    ACTION_SIZE, ActionsRow, DraggedTab, DraggedTabView, GroupSpot, ROW_HEIGHT, RowContext,
    SHARED_TAB_HEIGHT, SMALL_BUTTON, StripMenu, click_position, glyph_asset, ring, tip_below,
};

/// The name of a group is at most this wide (`maxWidth: 224`).
const LABEL_MAX: f32 = 224.;
/// The buttons beside a group's name (`groupButtonSx`).
const GROUP_BUTTON: f32 = 27.;
/// How wide the drawing of a layout is among the choices of "Pane layout".
const CHOICE_DIAGRAM: f32 = 56.;

/// How a group looks in its row this frame.
pub(crate) struct GroupLook {
    /// The group's key in the model, by which its tabs are folded away or out.
    key: String,
    /// The tab the group has in front, which stands for it.
    pub front: TerminalTab,
    members: Vec<String>,
    placement: Placement,
    expanded: bool,
    /// One of its panes is the pane of the row.
    pub current: bool,
    pub surface: GroupSurface,
    colored: bool,
    name: String,
    /// Its name is the address of a host, which is cut in its middle.
    host_named: bool,
    glyph: TabGlyph,
    tip: String,
    action: Option<GroupAction>,
    action_hint: String,
    unread: bool,
    /// The name with the buttons beside it: how wide, and whether it stays in sight while the
    /// tabs scroll beneath it.
    pub header_width: f32,
    pub sticky: bool,
    label_width: f32,
    /// Where its box and its name were painted last, for a tab dragged over them.
    field: AnchorBounds,
    header: AnchorBounds,
}

impl GroupLook {
    /// The group as a dragged tab finds it.
    pub fn spot(&self) -> GroupSpot {
        GroupSpot {
            key: self.key.clone(),
            front: self.front.id.clone(),
            first: self.members.first().cloned().unwrap_or_default(),
            last: self.members.last().cloned().unwrap_or_default(),
            field: self.field.clone(),
            header: self.header.clone(),
        }
    }
}

/// `LayoutDiagram`: a pane layout in miniature, `width` px wide. The pane `active` stands out.
/// With `hover` the drawing takes that color while the pointer is over the named group.
pub(crate) fn layout_diagram(
    root: &PaneNode,
    active: &str,
    width: f32,
    color: Hsla,
    hover: Option<(SharedString, Hsla)>,
) -> Div {
    let scale = width / 64.;
    let gap = if width < 30. { 2.5 } else { 1. };
    let mut diagram = div().relative().flex_none().w(px(width)).h(px(42. * scale));
    for entry in flatten_pane_layout(root).panes {
        let rect = entry.rect;
        let lit = entry.pane.id == active;
        let ink = move |color: Hsla| {
            if lit {
                color
            } else {
                alpha(color, color.a * 0.3)
            }
        };
        let mut pane = div()
            .absolute()
            .left(px((rect.x as f32 * 64. + gap) * scale))
            .top(px((rect.y as f32 * 42. + gap) * scale))
            .w(px((rect.width as f32 * 64. - 2. * gap).max(1.) * scale))
            .h(px((rect.height as f32 * 42. - 2. * gap).max(1.) * scale))
            .rounded(px((gap + 1.) * scale))
            .bg(ink(color));
        if let Some((group, color)) = &hover {
            let over = ink(*color);
            pane = pane.group_hover(group.clone(), move |s| s.bg(over));
        }
        diagram = diagram.child(pane);
    }
    diagram
}

impl AppShell {
    /// What a button of a row does, it does in that row's tab view (`here`).
    fn focus_row_view(&mut self, view_id: Option<&str>) {
        if let Some(view) = view_id {
            self.tabs.focus_tab_view(view);
        }
    }

    /// The keyboard goes back to the tab in front (`focusActiveTab`).
    fn focus_front_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.active_id.clone() {
            self.focus_terminal(&id, window, cx);
        }
    }

    /// How a group of the strip looks this frame (`SessionTabGroup`). `room` is what the tabs
    /// of the row have to share. `None` for an entry that is no group: a tab without a session.
    pub(crate) fn group_look(
        &self,
        entry: &StripGroup<'_>,
        ctx: &RowContext,
        room: f32,
        theme: &Theme,
        window: &Window,
    ) -> Option<GroupLook> {
        let front = entry.front;
        // A pane that is still asking takes the name of the host it was added to.
        let named = front.new_pane.as_ref().and_then(|_| {
            entry
                .members
                .iter()
                .copied()
                .find(|item| item.profile.is_some() && item.new_pane.is_none())
        });
        let tab = named.unwrap_or(front);
        let profile = tab.profile.as_ref()?;
        let color = entry.color.as_deref().and_then(try_hex);
        let current = entry.members.iter().any(|item| item.pane_id == ctx.pane_id);
        let name = group_name(tab);
        let action = group_actions(entry.placement).first().copied();
        let unread = entry
            .members
            .iter()
            .any(|item| self.tabs.unread_output_ids.contains(&item.id));
        let count = entry.members.len();

        // The name is as wide as what it shows, up to its bound; one that stays in sight
        // leaves half the room to the tabs.
        let written = label(name.clone())
            .size(13.)
            .weight(550.)
            .tracking(-0.1)
            .natural_width(window);
        let dot = if unread { 12. } else { 0. };
        let mut label_width = (8. + 16. + 6. + written + dot + 2.).min(LABEL_MAX);
        let mut beside = GROUP_BUTTON;
        if !entry.expanded && count > 1 {
            beside += 8. + 14. + label(count.to_string()).size(12.).natural_width(window);
        }
        if action.is_some() {
            beside += GROUP_BUTTON;
        }
        if entry.expanded && color.is_none() {
            // The hairline that ends a name without a color, and the space before it.
            beside += 5.;
        }
        let sticky = header_sticks(ctx.width, entry.expanded);
        if sticky {
            label_width = label_width.min((sticky_header_max(room) - beside).max(0.));
        }
        Some(GroupLook {
            key: entry.key.clone(),
            front: front.clone(),
            members: entry.members.iter().map(|item| item.id.clone()).collect(),
            placement: entry.placement,
            expanded: entry.expanded,
            current,
            surface: group_surface(theme, current, color, entry.expanded),
            colored: color.is_some(),
            host_named: !is_kept_tab(tab) && !matches!(profile, SessionProfile::Local(_)),
            glyph: group_glyph(tab, &self.catalog.ssh.hosts, &self.catalog.profiles)?,
            tip: format!(
                "{} · Drag to reorder the group or place {} in a pane",
                group_hint(tab),
                member_name(front, Some(&self.tabs.tabs))
            ),
            action,
            action_hint: group_action_hint(entry, &name),
            name,
            unread,
            header_width: label_width + beside,
            sticky,
            label_width,
            field: AnchorBounds::default(),
            header: AnchorBounds::default(),
        })
    }

    /// A group in its row: its name with the buttons beside it, then its tabs. The name is
    /// laid over the start of the group, `shift` px along it while it stays in sight
    /// (`position: sticky`), and a tab that scrolls under it is out of the pointer's reach.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_group(
        &self,
        group: &GroupLook,
        tabs: Vec<AnyElement>,
        shift: f32,
        drop_edge: Option<Edge>,
        ctx: &RowContext,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let surface = group.surface;
        let front = group.front.id.clone();
        let count = group.members.len();
        // A group on screen reads as text; one waiting behind the others steps back.
        let ink = if group.placement == Placement::Background {
            p.text.secondary
        } else {
            p.text.primary
        };
        let hover = p.action.hover;

        let label_anchor = AnchorBounds::default();
        let name = if group.host_named {
            host_name(group.name.clone())
        } else {
            label(group.name.clone())
        };
        let dragged = DraggedTab {
            tab_id: front.clone(),
            title: group.name.clone().into(),
            icon: glyph_asset(&group.glyph),
        };
        let shell = cx.entity().downgrade();
        let whole = count > 1;
        let name_button = div()
            .id(ElementId::Name(format!("tab-group-label-{front}").into()))
            .debug_selector(|| format!("tab-group-label-{front}"))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .w(px(group.label_width))
            .pl(px(8.))
            .pr(px(2.))
            .gap(px(6.))
            .rounded(px(7.))
            .overflow_hidden()
            .cursor(CursorStyle::OpenHand)
            .hover(move |s| s.bg(hover))
            .tab_stop(true)
            .focusable()
            .focus_visible(move |s| s.shadow(vec![ring(ink)]))
            .child(self.tab_mark(
                &group.front.id,
                &group.glyph,
                16.,
                surface.ink.unwrap_or(ink),
                theme,
            ))
            .child(
                name.size(13.)
                    .weight(550.)
                    .line_height(18.59)
                    .tracking(-0.1)
                    .color(ink)
                    .grow(),
            )
            .when(group.unread, |el| {
                el.child(
                    div()
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(p.primary.main),
                )
            })
            .child(bounds_probe(&label_anchor))
            .tooltip(Tooltip::anchored(
                group.tip.clone(),
                label_anchor.clone(),
                TipPlacement::Bottom,
            ))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener({
                let front = front.clone();
                move |this, _: &ClickEvent, window, cx| this.show_tab(&front, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let (row, view, front) = (ctx.key.clone(), ctx.view_id.clone(), front.clone());
                    let anchor = label_anchor.clone();
                    move |this, event: &MouseDownEvent, window, cx| {
                        // The menu gives the keyboard back to where it was.
                        window.prevent_default();
                        cx.stop_propagation();
                        let position = menu::below(&anchor).unwrap_or(event.position);
                        this.open_group_menu(&row, view.as_deref(), &front, position, cx);
                    }
                }),
            )
            .on_drag(dragged, move |dragged, _, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    if whole {
                        shell.group_drag_started(&dragged.tab_id, cx);
                    } else {
                        shell.tab_drag_started(&dragged.tab_id, cx);
                    }
                });
                cx.new(|_| DraggedTabView(dragged.clone()))
            });

        let mut header = div()
            .id(ElementId::Name(format!("tab-group-header-{front}").into()))
            .absolute()
            .left(px(GROUP_PADDING + shift))
            .top(px(GROUP_PADDING))
            .h(px(SHARED_TAB_HEIGHT))
            .w(px(group.header_width))
            .flex()
            .items_center()
            .rounded(px(7.))
            .occlude()
            .child(bounds_probe(&group.header))
            .child(name_button);
        if !group.expanded && count > 1 {
            let (row, key) = (ctx.key.clone(), group.key.clone());
            let (count_tip, count_probe) = tip_below(format!("Show all {count} tabs"));
            header = header.child(
                div()
                    .id(ElementId::Name(format!("tab-group-count-{front}").into()))
                    .flex()
                    .flex_none()
                    .items_center()
                    .px(px(4.))
                    .h(px(24.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .tooltip(count_tip)
                    .child(
                        label(count.to_string())
                            .size(12.)
                            .color(p.text.secondary)
                            .no_truncate(),
                    )
                    .child(icon("KeyboardDoubleArrowRight", 14., p.text.secondary))
                    .child(count_probe)
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.strip.toggle_group(&row, &key, false);
                        cx.notify();
                    })),
            );
        }
        if let Some(action) = group.action {
            let (front, members) = (front.clone(), group.members.clone());
            header = header.child(
                IconButton::new(
                    ElementId::Name(format!("tab-group-action-{front}").into()),
                    action.icon(),
                )
                .icon_size(16.)
                .padding((GROUP_BUTTON - 16.) / 2.)
                .ink(p.text.secondary)
                .tooltip(group.action_hint.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.run_group_action(action, &front, &members, cx);
                })),
            );
        }
        let more_anchor = AnchorBounds::default();
        header = header.child(
            IconButton::new(
                ElementId::Name(format!("tab-group-more-{front}").into()),
                "MoreHoriz",
            )
            .icon_size(16.)
            .padding((GROUP_BUTTON - 16.) / 2.)
            .ink(p.text.secondary)
            .track_bounds(&more_anchor)
            .on_click(cx.listener({
                let (row, view, front) = (ctx.key.clone(), ctx.view_id.clone(), front.clone());
                let anchor = more_anchor.clone();
                move |this, event: &ClickEvent, _, cx| {
                    let position = menu::below(&anchor).unwrap_or_else(|| click_position(event));
                    this.open_group_menu(&row, view.as_deref(), &front, position, cx);
                }
            })),
        );
        if group.expanded {
            // A color makes the name a cell of its own; without one, a hairline ends it.
            header = header.bg(surface.label_bg.unwrap_or(surface.bg));
            if group.sticky {
                header = header.shadow(vec![BoxShadow {
                    color: surface.bg,
                    offset: point(px(3.), px(0.)),
                    blur_radius: px(4.),
                    spread_radius: px(0.),
                    inset: false,
                }]);
            }
            if !group.colored {
                header = header
                    .pr(px(4.))
                    .child(div().flex_none().h(px(13.)).w(px(1.)).bg(p.divider));
            }
        } else {
            // Folded away, the name is all there is of the group: the pointer on it lights
            // the split its front tab is part of.
            let hovered = front.clone();
            header = header.on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if this.strip.hover(&hovered, *over) {
                    cx.notify();
                }
            }));
        }
        // What letting go on the middle of the name would do, named over it.
        header = header.children(self.strip_hint_on(&front, true, theme));
        // The name lies over what is under it: a tab let go on it lands where the line shows.
        let drop_pane = ctx.pane_id.clone();
        header = header.on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
            cx.stop_propagation();
            this.drop_tab(&dragged.tab_id, &drop_pane, None, Edge::After, cx);
        }));

        let mut field = div()
            .id(ElementId::Name(format!("tab-group-{front}").into()))
            .debug_selector(|| format!("tab-group-{front}"))
            .relative()
            .flex()
            .flex_none()
            .mt(px(2.))
            .mr(px(GROUP_MARGIN))
            .h(px(ROW_HEIGHT - 4.))
            .p(px(GROUP_PADDING))
            .gap(px(GROUP_PADDING))
            .rounded(px(9.))
            .bg(surface.bg)
            .child(bounds_probe(&group.field))
            // The room the name takes at the start of the group.
            .child(div().flex_none().w(px(group.header_width)))
            .children(tabs);
        if let Some(edge) = drop_edge {
            // A group dragged here would stand on this side of the group.
            field = field.shadow(vec![BoxShadow {
                color: p.primary.main,
                offset: point(px(if edge == Edge::Before { 2. } else { -2. }), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            }]);
        }
        field.child(header).into_any_element()
    }

    /// The menu of a group, under what it was opened from.
    fn open_group_menu(
        &mut self,
        row: &str,
        view_id: Option<&str>,
        front: &str,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some(ShellMenu::Strip(StripMenu::Group {
            row: row.to_owned(),
            view_id: view_id.map(str::to_owned),
            front: front.to_owned(),
            position,
        }));
        cx.notify();
    }

    /// `groupActions`: what the tabs of a host do together about their place on screen.
    fn run_group_action(
        &mut self,
        action: GroupAction,
        front: &str,
        members: &[String],
        cx: &mut Context<Self>,
    ) {
        let ids: Vec<&str> = members.iter().map(String::as_str).collect();
        match action {
            GroupAction::Hide => {
                self.tabs.hide_panes(&ids);
            }
            GroupAction::ShowAlone => self.tabs.show_alone(&ids),
            GroupAction::PlaceRight => self.show_beside_focus(front, PaneDirection::Right),
            GroupAction::PlaceBelow => self.show_beside_focus(front, PaneDirection::Down),
        }
        self.tabs_changed(cx);
    }

    /// `showBesideFocus`: a tab comes into view beside the pane its own tab view has in focus.
    fn show_beside_focus(&mut self, tab_id: &str, direction: PaneDirection) {
        let front = tab_view_of(&self.tabs, tab_id).map(|view| view.front.clone());
        let pane = front
            .and_then(|id| self.tabs.tab(&id).map(|tab| tab.pane_id.clone()))
            .unwrap_or_else(|| self.tabs.active_pane_id.clone());
        self.tabs.place_tab_beside(tab_id, &pane, direction);
    }

    /// The buttons at the end of a row of the shared strip (`GroupActions`, and the switch of
    /// `TabStrip` after them): what to open, how the panes of the row's tab view share it, how
    /// to split what it shows.
    pub(crate) fn render_group_actions(
        &mut self,
        ctx: &RowContext,
        groups: &[TabGroup],
        stage: Option<&PaneNode>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> ActionsRow {
        let p = theme.palette;
        let key = &ctx.key;
        let id = |name: &str| ElementId::Name(format!("{name}-{key}").into());
        let front = ctx.front_id.as_deref().and_then(|id| self.tabs.tab(id));
        // A pane fills its own tab view, so the way back is offered in that view's row.
        let zoomed = self
            .tabs
            .zoomed_pane_id
            .as_deref()
            .filter(|zoomed| groups.iter().any(|group| group.root.id == *zoomed));
        let actions = row_actions(
            front,
            stage.map_or(0, count_panes),
            zoomed,
            self.prefs.split_inherits_session,
        );
        let room_for_view = can_add_tab_view(&self.tabs.tab_views);
        let mut row = ActionsRow::new(theme);

        // The menu opens over the button, with "New tab" under the pointer: a second click
        // there is a new tab.
        let anchor = AnchorBounds::default();
        row = row.add(
            IconButton::new(id("strip-new"), "Add")
                .tooltip("New")
                .track_bounds(&anchor)
                .on_click(cx.listener({
                    let (view, anchor) = (ctx.view_id.clone(), anchor.clone());
                    move |this, event: &ClickEvent, _, cx| {
                        let position = match anchor.get() {
                            Some(bounds) => bounds.origin + point(px(-12.), px(-8.)),
                            None => click_position(event),
                        };
                        this.menu = Some(ShellMenu::Strip(StripMenu::New {
                            view_id: view.clone(),
                            position,
                        }));
                        cx.notify();
                    }
                })),
            SMALL_BUTTON,
        );
        if actions.session.is_some() || actions.laid_out.is_some() {
            row = row.divider(theme);
        }
        // Ahead of the split buttons: the row grows to the left, so those stay under the
        // pointer.
        if actions.laid_out.is_some() {
            let anchor = AnchorBounds::default();
            row = row.add(
                IconButton::new(id("strip-layout"), "ViewQuiltOutlined")
                    .icon_size(17.)
                    .tooltip("Pane layout")
                    .track_bounds(&anchor)
                    .on_click(cx.listener({
                        let (view, anchor) = (ctx.view_id.clone(), anchor.clone());
                        move |this, event: &ClickEvent, _, cx| {
                            let position =
                                menu::below(&anchor).unwrap_or_else(|| click_position(event));
                            this.menu = Some(ShellMenu::Strip(StripMenu::Layout {
                                view_id: view.clone(),
                                position,
                            }));
                            cx.notify();
                        }
                    })),
                ACTION_SIZE,
            );
            if let Some(zoomed) = actions.zoomed.clone() {
                // Blue marks a pane that fills the window for now, with the others still
                // behind it.
                row = row.add(
                    IconButton::new(id("strip-restore"), "CloseFullscreenOutlined")
                        .icon_size(15.)
                        .ink(p.primary.main)
                        .tooltip(self.chord_tooltip("Restore panes", "pane.zoom"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.tabs.toggle_zoom(Some(&zoomed));
                            this.focus_front_tab(window, cx);
                            this.tabs_changed(cx);
                        })),
                    25.,
                );
            }
        }
        if let Some(session) = &actions.session {
            for (name, glyph, direction, command) in [
                (
                    "strip-split-right",
                    "VerticalSplitOutlined",
                    PaneDirection::Right,
                    "pane.split.right",
                ),
                (
                    "strip-split-down",
                    "HorizontalSplitOutlined",
                    PaneDirection::Down,
                    "pane.split.down",
                ),
            ] {
                let source = session.clone();
                row = row.add(
                    IconButton::new(id(name), glyph)
                        .icon_size(17.)
                        .tooltip(
                            self.chord_tooltip(split_label(actions.copies, direction), command),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            // A session a server keeps is split by that server.
                            this.split_beside_here(Some(&source), direction, cx);
                            this.tabs_changed(cx);
                        })),
                    ACTION_SIZE,
                );
            }
            let (view, source) = (ctx.view_id.clone(), session.clone());
            row = row.add(
                IconButton::new(id("strip-split-view"), "TabView")
                    .icon_size(17.)
                    .disabled(!room_for_view)
                    .tooltip(self.chord_tooltip("Split tab view", "tab-view.split"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.focus_row_view(view.as_deref());
                        this.split_tab_view_here(Some(&source), cx);
                        this.tabs_changed(cx);
                    })),
                ACTION_SIZE,
            );
        }
        // Groups are shown or hidden in every row of tabs at once: the one switch stands at
        // the end of the last.
        if ctx.last_row {
            let on = self.tabs.group_headers;
            let over = alpha(p.action.active, p.action.hover_opacity);
            let focus = alpha(p.text.primary, 0.5);
            let (switch_tip, switch_probe) = tip_below(if on {
                "Show all tabs ungrouped"
            } else {
                "Show tab groups"
            });
            let switch = div()
                .id(id("strip-groups"))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(ACTION_SIZE))
                .rounded(px(7.))
                .cursor_pointer()
                .when(on, |el| el.bg(p.action.selected))
                .hover(move |s| s.bg(over))
                .tab_stop(true)
                .focusable()
                .focus_visible(move |s| s.shadow(vec![ring(focus)]))
                .tooltip(switch_tip)
                .child(if on {
                    icon("ViewWeekOutlined", 17., p.primary.main)
                } else {
                    icon("LayersOutlined", 17., p.action.active)
                })
                .child(switch_probe)
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.tabs.toggle_group_headers();
                    this.tabs_changed(cx);
                }));
            row = row.divider(theme).add(switch, ACTION_SIZE);
        }
        row
    }

    /// The menus the rows of the shared strip open.
    pub(crate) fn strip_menu(&mut self, menu: &StripMenu, cx: &mut Context<Self>) -> Div {
        match menu {
            StripMenu::New { view_id, .. } => self.new_menu(view_id.as_deref(), cx),
            StripMenu::Layout { view_id, .. } => self.layout_menu(view_id.as_deref(), cx),
            StripMenu::Group {
                row,
                view_id,
                front,
                ..
            } => self.group_menu(row, view_id.as_deref(), front, cx),
            StripMenu::Arrange { .. } => self.arrange_menu(cx),
        }
    }

    /// "New": a tab, or a tab view beside this one.
    fn new_menu(&mut self, view_id: Option<&str>, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let overrides = self.keybinding_overrides();
        let chord = |command: &str| chord_label(command, &overrides);
        let room_for_view = can_add_tab_view(&self.tabs.tab_views);
        let (tab_view, new_view) = (view_id.map(str::to_owned), view_id.map(str::to_owned));
        menu::paper(&theme)
            .child(
                MenuItem::new("strip-new-tab", "New tab")
                    .icon("TabOutlined")
                    .chord(chord("tab.new"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.focus_row_view(tab_view.as_deref());
                        choose_pane(&mut this.tabs, None, PaneDirection::Right);
                        this.tabs_changed(cx);
                    })),
            )
            .child(
                MenuItem::new("strip-new-tab-view", "New tab view")
                    .icon("TabViewRight")
                    .chord(chord("tab-view.new"))
                    .disabled(!room_for_view)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.focus_row_view(new_view.as_deref());
                        choose_in_tab_view(&mut this.tabs);
                        this.tabs_changed(cx);
                    })),
            )
    }

    /// "Pane layout" (`LayoutChoices`): the ways the panes on screen can share it, each drawn
    /// as the window would look with it, and ahead of them the way back to one at a time.
    fn layout_menu(&mut self, view_id: Option<&str>, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let view = view_id
            .and_then(|id| self.tabs.tab_views.iter().find(|view| view.id == id))
            .cloned();
        let (groups, stage, front) = match view {
            Some(view) => (view.groups, Some(view.stage), Some(view.front)),
            None => (
                self.tabs.groups.clone().unwrap_or_default(),
                self.tabs.stage.clone(),
                self.tabs.active_id.clone(),
            ),
        };
        let front = front.and_then(|id| self.tabs.tab(&id).cloned());
        let (Some(tab), Some(stage)) = (front, stage) else {
            return menu::paper(&theme);
        };
        let pane = tab.pane_id.clone();
        let (hover, bright, quiet) = (p.action.hover, p.text.primary, p.text.secondary);
        // A row of a menu under the keyboard (`.Mui-focusVisible`).
        let under_keys = p.action.selected;
        // Each drawing is an item of the menu (`MenuItem` in `LayoutChoices`): the arrows
        // stop at it on their way down the menu, and Enter and Space choose it. Under the
        // keyboard it looks as it does under the pointer, on the tint of such a row.
        let choice = |name: &'static str, root: PaneNode| {
            let group: SharedString = format!("layout-choice-{name}").into();
            let pane = pane.clone();
            MenuChoice::new(ElementId::Name(group.clone()))
                .label(name)
                .content(move |choice, focused| {
                    let ink = if focused { bright } else { quiet };
                    choice
                        .group(group.clone())
                        .flex()
                        .flex_col()
                        .flex_none()
                        .items_center()
                        .gap(px(4.))
                        .px(px(menu::ITEM_PADDING_X))
                        .py(px(menu::ITEM_PADDING_Y))
                        .rounded(px(menu::ITEM_RADIUS))
                        .map(|choice| {
                            if focused {
                                choice.bg(under_keys)
                            } else {
                                choice.hover(move |s| s.bg(hover))
                            }
                        })
                        .child(layout_diagram(
                            &root,
                            &pane,
                            CHOICE_DIAGRAM,
                            ink,
                            Some((group.clone(), bright)),
                        ))
                        .child(
                            div()
                                .ui_font(12., 450.)
                                .line_height(px(18.))
                                .text_color(ink)
                                .whitespace_nowrap()
                                .group_hover(group, move |s| s.text_color(bright))
                                .child(name),
                        )
                })
        };
        let mut choices = div().flex().child(
            choice("Separate tabs", PaneNode::pane(pane.clone(), None)).on_click(cx.listener({
                let view = view_id.map(str::to_owned);
                move |this, _: &ClickEvent, _, cx| {
                    this.menu = None;
                    this.focus_row_view(view.as_deref());
                    this.tabs.arrange_tabs(TabArrangement::Tabs);
                    this.tabs_changed(cx);
                }
            })),
        );
        // A drawing takes no ids from the window's own.
        let ids = IdGen::sequential();
        for (mode, name) in layouts_for(count_panes(&stage)) {
            let root = compose_groups(&groups, &arrange_panes(&stage, &tab.id, mode, &ids));
            choices = choices.child(choice(name, root).on_click(cx.listener({
                let view = view_id.map(str::to_owned);
                move |this, _: &ClickEvent, _, cx| {
                    this.menu = None;
                    this.focus_row_view(view.as_deref());
                    this.tabs.layout_panes(mode);
                    this.tabs_changed(cx);
                }
            })));
        }
        let view = view_id.map(str::to_owned);
        // `saveSplitAction`: what is on screen can be kept as a workspace.
        let save_split = self.save_split_menu_item(&tab.id, cx);
        menu::paper(&theme)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(6.))
                    .pb(px(4.))
                    .child(div().px(px(10.)).pt(px(2.)).child(text(
                        "Panes on screen",
                        caption(),
                        p.text.secondary,
                    )))
                    .child(choices),
            )
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("strip-even-out", "Even out panes")
                    .icon("GridViewOutlined")
                    .chord(chord_label("pane.equalize", &self.keybinding_overrides()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.focus_row_view(view.as_deref());
                        this.tabs.equalize_panes();
                        this.tabs_changed(cx);
                    })),
            )
            .child(save_split)
    }

    /// The menu of a group: its tabs, whether they show in the row, where its panes stand, and
    /// the way to close them all.
    fn group_menu(
        &mut self,
        row: &str,
        view_id: Option<&str>,
        front: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let view = view_id.and_then(|id| self.tabs.tab_views.iter().find(|view| view.id == id));
        let (groups, stage, in_front) = match view {
            Some(view) => (
                Some(&view.groups),
                Some(&view.stage),
                Some(view.front.as_str()),
            ),
            None => (
                self.tabs.groups.as_ref(),
                self.tabs.stage.as_ref(),
                self.tabs.active_id.as_deref(),
            ),
        };
        let labels = view_labels(
            &self.tabs.tab_views,
            &self.tabs.tabs,
            self.tabs.group_headers,
        );
        let expansion = self.strip.expansion.get(row).cloned().unwrap_or_default();
        let entries = groups_in_strip(
            groups.map(Vec::as_slice).unwrap_or_default(),
            stage,
            &self.tabs.tabs,
            &expansion,
            in_front,
            Some(&labels),
        );
        let mut paper = menu::paper(&theme);
        let Some(entry) = entries.iter().find(|entry| entry.front.id == front) else {
            return paper;
        };
        let named = entry
            .members
            .iter()
            .copied()
            .find(|item| item.profile.is_some() && item.new_pane.is_none())
            .filter(|_| entry.front.new_pane.is_some())
            .unwrap_or(entry.front);
        let kept = is_kept_tab(named);
        // The tab of the group that can end its session on the server (`sessionTab`).
        let ender = session_tab(named, &entry.members).map(|tab| tab.id.clone());
        let members: Vec<String> = entry.members.iter().map(|item| item.id.clone()).collect();
        let actions = group_actions(entry.placement);
        let tiled = labels.get(front).is_some_and(|label| label.tile.is_some());
        if members.len() > 1 {
            for member in &entry.members {
                let Some(profile) = member.profile.as_ref().or(named.profile.as_ref()) else {
                    continue;
                };
                let is_front = member.id == front;
                let id = member.id.clone();
                paper = paper.child(
                    MenuItem::new(
                        ElementId::Name(format!("tab-group-member-{}", member.id).into()),
                        member_name(member, Some(&self.tabs.tabs)),
                    )
                    .icon(pane_icon(profile, member.tool))
                    .selected(is_front)
                    .trailing(
                        div()
                            .flex()
                            .flex_none()
                            .when(is_front, |check| {
                                check.ml(px(12.)).child(icon("Check", 18., p.text.primary))
                            })
                            .into_any_element(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.menu = None;
                        this.show_tab(&id, window, cx);
                    })),
                );
            }
            let (row, key, expanded) = (row.to_owned(), entry.key.clone(), entry.expanded);
            paper = paper.child(menu_divider(&theme)).child(
                MenuItem::new(
                    "tab-group-fold",
                    if expanded { "Hide tabs" } else { "Show tabs" },
                )
                .icon(if expanded {
                    "KeyboardDoubleArrowLeft"
                } else {
                    "KeyboardDoubleArrowRight"
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.strip.toggle_group(&row, &key, expanded);
                    cx.notify();
                })),
            );
        }
        for action in actions.iter().copied() {
            let (front, members) = (front.to_owned(), members.clone());
            paper = paper.child(
                MenuItem::new(
                    ElementId::Name(format!("tab-group-{}", action.label()).into()),
                    action.label(),
                )
                .icon(action.icon())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.run_group_action(action, &front, &members, cx);
                })),
            );
        }
        // A group whose tabs stand side by side can be kept as a workspace (`saveSplitAction`).
        if tiled {
            paper = paper.child(self.save_split_menu_item(front, cx));
        }
        if !actions.is_empty() {
            paper = paper.child(menu_divider(&theme));
        }
        let paper = paper.child(
            MenuItem::new(
                "tab-group-close",
                if kept {
                    "Detach session"
                } else {
                    "Close group"
                },
            )
            .icon(if kept { "LinkOff" } else { "Close" })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.menu = None;
                this.request_close_tabs(members.clone(), window, cx);
            })),
        );
        if !kept {
            return paper;
        }
        // Ending stops the session for everyone, where detaching only closes its tabs.
        let mut end = MenuItem::new("tab-group-end-session", END_SESSION_ROW)
            .icon("Close")
            .destructive()
            .disabled(ender.is_none());
        end = match ender {
            Some(tab) => end.on_click(cx.listener(move |this, _, _, cx| {
                this.menu = None;
                // `askEndGroupSession`: the hub asks first, where ending is asked about.
                if let Some(tab) = this.tabs.tab(&tab).cloned() {
                    let prefs = RexPrefs::from(&this.prefs);
                    this.rex_asked(ask_end_group_session(&tab, &prefs), cx);
                }
            })),
            None => end.secondary(RECONNECT_TO_END),
        };
        paper.child(end)
    }
}
