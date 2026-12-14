//! `client/src/layout/Sidebar.tsx`, `components/sidebar/RailItem.tsx` and
//! `components/PanelResizeHandle.tsx`: the window sidebar. A rail of icons along the
//! window edge and, beside it, one panel at a time (hosts, the file browser,
//! containers and VMs, or port forwarding). The panel is a card that grows out of its
//! rail icon, so the two read as one shape; clicking the icon again closes it and
//! leaves the rail.
//!
//! The rail is drawn after the panel and the panes, as the TypeScript stacks it above
//! them: an item's carved label and the connector into the card overlap both.

use muxus_app::features::sidebar_rail::geometry::{
    CARD_INSET, CARD_RADIUS, RAIL_ITEM_GAP, RAIL_ITEM_INSET, RAIL_ITEM_INSET_PINNED,
    RAIL_ITEM_SIZE, RAIL_ITEM_TRAILING, RAIL_PADDING_BOTTOM, RAIL_PADDING_TOP, rail_width,
};
use muxus_app::features::sidebar_rail::outline::{self, Ink, Paint, Seg, Shape};
use muxus_app::features::sidebar_rail::refresh::{SETTLE, live_connections_key};
use muxus_app::features::sidebar_rail::views::{
    CarveEnd, SIDEBAR_VIEWS, SidebarView, SidebarViews, carve_end, forwarding_label,
    forwards_badge, rail_key_target,
};
use muxus_app::sidebar_width::{DEFAULT_SIDEBAR_WIDTH, clamp_sidebar_width};
use muxus_app::state::tabs::TabView;
use muxus_store::prefs::layout::{
    DEFAULT_ENVIRONMENTS_PANEL_WIDTH, MIN_ENVIRONMENTS_PANEL_WIDTH, clamp_environments_panel_width,
};
use muxus_ui::gpui_kit::{
    AnyElement, Context, CursorStyle, ElementId, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, PathBuilder, Pixels,
    PlatformInput, Point, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div,
    point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme, fonts, layout};
use muxus_ui::widgets::focus::{focus_visible, keyed_focus};
use muxus_ui::widgets::{AnchorBounds, Placement, Tooltip, bounds_probe};

use crate::ui::prefs::{Side, theme_mode_icon, theme_mode_label};
use crate::ui::shell::{AppShell, ShellMenu, SidebarDrag, SidebarDragTarget};

/// How far an arrow key moves the grip.
const KEYBOARD_STEP: f64 = 20.;
/// Room the containers panel leaves for a usable workspace when widened.
const ENVIRONMENTS_WIDE_RESERVE: f32 = 560.;

/// The width a key on the grip asks for: arrows move the edge facing the panes by
/// 20px (toward the panes widens), Home goes back to `default`. `None` for any other
/// key.
pub fn keyboard_width(key: &str, width: f64, on_right: bool, default: f64) -> Option<f64> {
    // The grip sits on the panel's right edge when the sidebar is on the left.
    let direction = if on_right { -1. } else { 1. };
    match key {
        "left" => Some(width - KEYBOARD_STEP * direction),
        "right" => Some(width + KEYBOARD_STEP * direction),
        "home" => Some(default),
        _ => None,
    }
}

/// One entry of the rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailEntry {
    View(SidebarView),
    Monitor,
    History,
    Appearance,
    Shortcuts,
    Settings,
    Pin,
}

/// What the rail remembers between frames.
#[derive(Default)]
pub struct RailState {
    /// The item under the pointer.
    pub hovered: Option<RailEntry>,
    /// A click answers the label; it steps aside until the pointer comes back.
    pub suppressed: Option<RailEntry>,
    /// The rail's views take the arrow keys while it has the keyboard.
    pub focus: Option<FocusHandle>,
}

/// The sidebar's parts, which the window lays out around the panes.
pub struct SidebarParts {
    pub rail: AnyElement,
    pub rail_width: f32,
    /// The panel's frame beside the rail, while it is open.
    pub frame: Option<AnyElement>,
    /// The file browser spread over the panes, while it fills the window.
    pub full: Option<AnyElement>,
}

/// How an item of the rail looks and what it says.
struct RailItem {
    entry: RailEntry,
    label: String,
    short_label: &'static str,
    icon: &'static str,
    active: bool,
    connected: bool,
    above: CarveEnd,
    below: CarveEnd,
    /// The badge's text, and whether it warns.
    badge: Option<(String, bool)>,
}

impl RailItem {
    fn new(entry: RailEntry, label: impl Into<String>, icon: &'static str) -> Self {
        let label = label.into();
        Self {
            entry,
            short_label: "",
            label,
            icon,
            active: false,
            connected: false,
            above: CarveEnd::Shoulder,
            below: CarveEnd::Shoulder,
            badge: None,
        }
    }
}

impl AppShell {
    /// Change the sidebar's views, and carry the change to everything that follows them:
    /// a hidden sidebar asked for, the containers hub and the forwarding panel.
    pub fn change_sidebar(
        &mut self,
        change: impl FnOnce(&mut SidebarViews, &mut bool),
        cx: &mut Context<Self>,
    ) {
        let was_forwarding = self.sidebar_views.forwarding_open;
        let mut collapsed = self.prefs.sidebar_collapsed;
        change(&mut self.sidebar_views, &mut collapsed);
        // Filling the window is a look at the files, not a state of the sidebar: going
        // anywhere else ends it.
        if !self.sidebar_views.shows(SidebarView::Files) {
            self.files_full = false;
        }
        if collapsed != self.prefs.sidebar_collapsed {
            self.prefs.sidebar_collapsed = collapsed;
            self.prefs_changed(cx);
        }
        self.push_environments_scope(cx);
        if self.sidebar_views.forwarding_open && !was_forwarding {
            self.refresh_forwarding(cx);
        }
        cx.notify();
    }

    /// Spread the file browser over the panes, or shrink it back to the sidebar.
    pub fn set_files_full(&mut self, full: bool, cx: &mut Context<Self>) {
        let full = full && self.sidebar_views.shows(SidebarView::Files);
        if self.files_full != full {
            self.files_full = full;
            cx.notify();
        }
    }

    /// Ask for the forwarding panel's lists again (`invalidateQueries`).
    pub fn refresh_forwarding(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.ensure_forwarding_panel(cx) {
            panel.update(cx, |panel, cx| panel.refresh(cx));
        }
    }

    /// `useForwardingRefresh`: a connection of this window came or went. Ask now, and
    /// again once a closed session's transport and forwards have gone after its tab.
    pub fn forwarding_connections_changed(&mut self, cx: &mut Context<Self>) {
        let key = live_connections_key(self.tabs.tabs.iter().map(|tab| tab.conn_id.as_deref()));
        if key == self.forwarding_connections {
            return;
        }
        self.forwarding_connections = key;
        if self.features.forwarding.is_none() {
            return;
        }
        self.refresh_forwarding(cx);
        self.forwarding_settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.refresh_forwarding(cx));
        }));
    }

    /// The panel's width for the view in front (`Sidebar.tsx`): hosts and files share
    /// one width, so switching between them never reflows the terminals; the other two
    /// keep the widths they were designed for.
    fn sidebar_frame_width(&self, view: SidebarView, container: f32, wide: bool) -> f32 {
        let rail = rail_width(self.prefs.sidebar_rail_pinned);
        let min_environments = MIN_ENVIRONMENTS_PANEL_WIDTH as f32;
        match view {
            SidebarView::Environments if wide => (container - ENVIRONMENTS_WIDE_RESERVE - rail)
                .min(container * 0.75)
                .max(min_environments),
            SidebarView::Environments => (clamp_environments_panel_width(
                self.prefs.environments_panel_width,
                container as f64,
            ) as f32)
                .min(container - ENVIRONMENTS_WIDE_RESERVE)
                .max(min_environments),
            SidebarView::Forwarding => (self.prefs.sidebar_width as f32)
                .max(layout::FORWARDING_PANEL_WIDTH)
                .min(container * 0.45),
            SidebarView::Hosts | SidebarView::Files => {
                (clamp_sidebar_width(self.prefs.sidebar_width, container as f64) as f32)
                    .min(container * 0.45)
            }
        }
    }

    pub fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> SidebarParts {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.prefs.sidebar_position == Side::Right;
        let pinned = self.prefs.sidebar_rail_pinned;
        let rail_w = rail_width(pinned);
        let container = muxus_ui::zoom::unzoom(window.viewport_size().width);
        let views = self.sidebar_views.clone();
        let view = views.view;
        // The host whose open-sessions menu shows stays marked in the tree.
        let sessions_key = match &self.menu {
            Some(ShellMenu::HostSessions { host, .. }) => Some(host.key()),
            _ => None,
        };
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_sessions_menu_key(sessions_key, cx)
        });

        let full = self.files_full && views.shows(SidebarView::Files);
        let mut frame = None;
        let mut full_surface = None;
        if views.panel_open {
            let wide = view == SidebarView::Environments && self.environments_widened(cx);
            let width = self.sidebar_frame_width(view, container, wide);
            let content = match view {
                SidebarView::Hosts => Some(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(self.sidebar.clone())
                        .into_any_element(),
                ),
                SidebarView::Files => self.sidebar_file_browser(),
                SidebarView::Environments => self.render_environments_panel(window, cx),
                SidebarView::Forwarding => self
                    .ensure_forwarding_panel(cx)
                    .map(IntoElement::into_any_element),
            };
            // The first rail item stands level with the card's top edge and runs straight
            // into it, so the card has no corner to round there.
            let mut card = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .border_1()
                .border_color(p.sidebar_edge)
                .rounded(px(CARD_RADIUS))
                .bg(p.sidebar_sheet)
                .children(content);
            if view.index() == 0 {
                card = if on_right {
                    card.rounded_tr(px(0.))
                } else {
                    card.rounded_tl(px(0.))
                };
            }
            let surface = div().flex().bg(p.sidebar).py(px(CARD_INSET));
            let surface = if on_right {
                surface.pl(px(CARD_INSET))
            } else {
                surface.pr(px(CARD_INSET))
            }
            .child(card)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.files_full && event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.set_files_full(false, cx);
                }
            }));
            let mut body = div()
                .id("sidebar-frame")
                .relative()
                .flex()
                .flex_none()
                .h_full()
                .w(px(width))
                .bg(p.sidebar);
            // The card's edge takes the place of the rail's, a pixel into it.
            body = if on_right {
                body.mr(px(-1.))
            } else {
                body.ml(px(-1.))
            };
            if full {
                // Over the panes rather than beside them, from the rail to the far edge of
                // the window. The frame keeps its place and its width: the panes beside it
                // are never resized.
                let spread = surface.absolute().top_0().bottom_0();
                full_surface = Some(
                    if on_right {
                        spread.left_0().right(px(rail_w - 1.))
                    } else {
                        spread.left(px(rail_w - 1.)).right_0()
                    }
                    .into_any_element(),
                );
            } else {
                body = body.child(surface.flex_1().min_w_0());
                let grip = match view {
                    SidebarView::Hosts | SidebarView::Files => {
                        Some((SidebarDragTarget::Sidebar, width, DEFAULT_SIDEBAR_WIDTH))
                    }
                    SidebarView::Environments if !wide => Some((
                        SidebarDragTarget::Environments,
                        width,
                        DEFAULT_ENVIRONMENTS_PANEL_WIDTH,
                    )),
                    _ => None,
                };
                if let Some((target, width, default)) = grip {
                    body =
                        body.child(self.render_grip(target, width, default, container, window, cx));
                }
            }
            frame = Some(body.into_any_element());
        }

        SidebarParts {
            rail: self.render_rail(&views, window, cx),
            rail_width: rail_w,
            frame,
            full: full_surface,
        }
    }

    /// `PanelResizeHandle`: an `<hr tabIndex=0>` on the frame's edge toward the panes.
    /// Focused, the arrow keys resize the panel.
    fn render_grip(
        &self,
        target: SidebarDragTarget,
        width: f32,
        default: f64,
        container: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.theme().palette;
        let on_right = self.prefs.sidebar_position == Side::Right;
        let dragging = self.sidebar_drag.is_some();
        let group: SharedString = "sidebar-resize".into();
        let id = ElementId::Name("sidebar-resize".into());
        let focus = keyed_focus(&id, window, cx);
        let keyboard = focus_visible(&focus, window);
        let grip = div()
            .id(id)
            .track_focus(&focus)
            .group(group.clone())
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(8.))
            .cursor(CursorStyle::ResizeLeftRight)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                let Some(next) =
                    keyboard_width(&event.keystroke.key, f64::from(width), on_right, default)
                else {
                    return;
                };
                cx.stop_propagation();
                this.set_sidebar_drag_width(target, next, container);
                this.prefs_changed(cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener({
                    let focus = focus.clone();
                    move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.focus(&focus, cx);
                        if event.click_count == 2 {
                            this.sidebar_drag = None;
                            this.set_sidebar_drag_width(target, default, container);
                            this.prefs_changed(cx);
                        } else {
                            this.sidebar_drag = Some(SidebarDrag {
                                target,
                                start_x: muxus_ui::zoom::unzoom(event.position.x),
                                start_width: width,
                            });
                        }
                        cx.notify();
                    }
                }),
            )
            .child({
                let line = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(2.5))
                    .w(px(3.))
                    .bg(p.primary.main);
                // Shown on hover, while dragging and with keyboard focus (`:focus-visible`).
                if dragging || keyboard {
                    line
                } else {
                    line.invisible().group_hover(group, |s| s.visible())
                }
            });
        if on_right {
            grip.left(px(-4.)).into_any_element()
        } else {
            grip.right(px(-4.)).into_any_element()
        }
    }

    /// Store a width the grip asks for, clamped as the panel it sizes is.
    pub fn set_sidebar_drag_width(
        &mut self,
        target: SidebarDragTarget,
        width: f64,
        container: f32,
    ) {
        match target {
            SidebarDragTarget::Sidebar => {
                self.prefs.sidebar_width = clamp_sidebar_width(width, f64::from(container));
            }
            SidebarDragTarget::Environments => {
                self.prefs.environments_panel_width =
                    clamp_environments_panel_width(width, f64::from(container));
            }
        }
    }

    fn render_rail(
        &mut self,
        views: &SidebarViews,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.prefs.sidebar_position == Side::Right;
        let pinned = self.prefs.sidebar_rail_pinned;
        let rail_w = rail_width(pinned);
        let connected = views.connected();
        let focus = self
            .rail
            .focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let current = views.view;

        let mut items: Vec<RailItem> = SIDEBAR_VIEWS
            .iter()
            .enumerate()
            .map(|(index, &entry)| {
                let mut item = RailItem::new(RailEntry::View(entry), entry.label(), entry.icon());
                item.short_label = entry.label();
                item.connected = connected == Some(entry);
                // The first item stands at the top of the sheet beside the rail.
                item.above = if index == 0 {
                    CarveEnd::Open
                } else {
                    carve_end(Some(index - 1), connected)
                };
                item.below = carve_end(Some(index + 1), connected);
                if entry == SidebarView::Forwarding {
                    item.label = forwarding_label(&self.forwards);
                    item.badge = forwards_badge(self.forwards.total)
                        .map(|text| (text, self.forwards.warns()));
                }
                item
            })
            .collect();
        let mut monitor = RailItem::new(RailEntry::Monitor, "Host monitor", "MonitorHeartOutlined");
        monitor.above = carve_end(Some(SIDEBAR_VIEWS.len() - 1), connected);
        monitor.active = self
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.view == Some(TabView::Monitor));
        items.push(monitor);

        let mode = self.prefs.theme_mode;
        let mut appearance = RailItem::new(
            RailEntry::Appearance,
            format!("Appearance: {}", theme_mode_label(mode)),
            theme_mode_icon(mode),
        );
        appearance.short_label = "Appearance";
        // Lit while its menu is open, so the two read as one.
        appearance.active = matches!(self.menu, Some(ShellMenu::Appearance { .. }));
        let mut pin = RailItem::new(
            RailEntry::Pin,
            if pinned { "Unpin labels" } else { "Pin labels" },
            if pinned { "PushPin" } else { "PushPinOutlined" },
        );
        // The last item stands at the bottom of the sheet beside the rail.
        pin.below = CarveEnd::Open;
        let lower = vec![
            RailItem::new(RailEntry::History, "Session history", "HistoryOutlined"),
            appearance,
            RailItem::new(
                RailEntry::Shortcuts,
                "Keyboard shortcuts",
                "KeyboardOutlined",
            ),
            RailItem::new(RailEntry::Settings, "Settings", "SettingsOutlined"),
            pin,
        ];

        // The rail has no line of its own: it is part of the canvas the sheets sit on.
        // Its last pixel toward the panel is the one the card draws its edge in.
        let canvas_fill = div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(rail_w - 1.))
            .bg(p.sidebar);
        let canvas_fill = if on_right {
            canvas_fill.right_0()
        } else {
            canvas_fill.left_0()
        };
        let mut rail = div()
            .id("sidebar-rail")
            .track_focus(&focus)
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                // Arrow keys move between the views and bring the one they land on to the
                // front.
                if let Some(target) = rail_key_target(current, event.keystroke.key.as_str()) {
                    cx.stop_propagation();
                    this.change_sidebar(|views, collapsed| views.set_view(collapsed, target), cx);
                }
            }))
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(rail_w))
            .flex()
            .flex_col()
            .gap(px(RAIL_ITEM_GAP))
            .pt(px(RAIL_PADDING_TOP))
            .pb(px(RAIL_PADDING_BOTTOM))
            .child(canvas_fill);
        rail = if on_right {
            rail.right_0()
        } else {
            rail.left_0()
        };
        if views.panel_open {
            rail = rail.child(connector(&theme, rail_w, pinned, on_right, current.index()));
        }
        for item in items {
            rail = rail.child(self.render_rail_item(item, &theme, window, cx));
        }
        rail = rail.child(div().flex_1().min_h(px(RAIL_ITEM_GAP)));
        for item in lower {
            rail = rail.child(self.render_rail_item(item, &theme, window, cx));
        }
        rail.into_any_element()
    }

    /// `RailItem`: a square icon button. While the rail is not pinned its label has no
    /// room, so hovering the item carves the label out of the rail instead; the rail
    /// itself never grows. The item joined to the open panel shows no carved label (the
    /// connector already draws that outline there) and names itself with a tooltip.
    fn render_rail_item(
        &mut self,
        item: RailItem,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let on_right = self.prefs.sidebar_position == Side::Right;
        let pinned = self.prefs.sidebar_rail_pinned;
        let entry = item.entry;
        let carved = !pinned && !item.connected;
        let hovered = self.rail.hovered == Some(entry);
        let revealed = carved && hovered && self.rail.suppressed != Some(entry);
        let lit = item.active || item.connected;
        let ink = if lit {
            p.primary.main
        } else if hovered {
            p.text.primary
        } else {
            p.text.secondary
        };
        let text = if pinned && !item.short_label.is_empty() {
            item.short_label.to_string()
        } else {
            item.label.clone()
        };
        let label_width = muxus_ui::text::measure_text(window, &text, fonts::BUTTON, 13., 450.)
            - 0.1 * text.chars().count() as f32;
        // The icon's square, then the label with 8px before it and 12px after.
        let carved_width = (RAIL_ITEM_SIZE + 8. + label_width + 12.).ceil();

        let highlight = if item.connected {
            None
        } else if item.active {
            Some(p.action.selected)
        } else if hovered {
            Some(p.action.hover)
        } else {
            None
        };
        let mut icon_box = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(RAIL_ITEM_SIZE))
            .child(icon(item.icon, 20., ink));
        if let Some((count, warns)) = &item.badge {
            let (fill, digits) = if *warns {
                (p.warning.main, p.warning.contrast_text)
            } else {
                (p.success.main, p.success.contrast_text)
            };
            icon_box = icon_box.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(1.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .flex()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(fill)
                    .child(
                        label(count.clone())
                            .size(9.)
                            .weight(600.)
                            .line_height(14.)
                            .color(digits)
                            .tabular_nums()
                            .no_truncate(),
                    ),
            );
        }

        let id = ElementId::Name(format!("rail-{entry:?}").into());
        let mut button = div()
            .id(id)
            .absolute()
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .cursor_pointer()
            .debug_selector(move || format!("rail-{entry:?}"))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.rail.hovered = Some(entry);
                    // Asked for on the way to the icon, the lists are there when it opens.
                    if entry == RailEntry::View(SidebarView::Forwarding) {
                        this.refresh_forwarding(cx);
                    }
                } else if this.rail.hovered == Some(entry) {
                    this.rail.hovered = None;
                    this.rail.suppressed = None;
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.rail.suppressed = Some(entry);
                this.on_rail_click(entry, window, cx);
                // The item a click joins to the panel names itself with a tooltip.
                // Chromium re-hovers what lands under a still pointer and MUI opens
                // it; GPUI only looks on a mouse move, so send one once the frame
                // that adds the tooltip is drawn (the first callback runs before it).
                // Window-level callbacks: dispatching from inside this view's update
                // would re-enter it through its own mouse handlers.
                window.on_next_frame(|window, _| {
                    window.on_next_frame(|window, cx| {
                        let event = MouseMoveEvent {
                            position: window.mouse_position(),
                            pressed_button: None,
                            modifiers: window.modifiers(),
                        };
                        window.dispatch_event(PlatformInput::MouseMove(event), cx);
                    });
                });
            }));
        button = if on_right {
            button.right_0().flex_row_reverse()
        } else {
            button.left_0()
        };
        button = if pinned {
            button.w_full()
        } else if revealed {
            button.w(px(carved_width))
        } else {
            button.w(px(RAIL_ITEM_SIZE))
        };
        if revealed {
            let shapes = outline::carve(carved_width, item.above, item.below);
            let shapes = if on_right {
                outline::mirror_x(&shapes, carved_width)
            } else {
                shapes
            };
            let theme = *theme;
            button = button.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        paint_outline(&shapes, bounds.origin, &theme, window)
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
        let mut backdrop = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .right_0()
            .rounded(px(6.));
        if let Some(color) = highlight {
            backdrop = backdrop.bg(color);
        }
        button = button.child(backdrop).child(icon_box);
        if pinned || revealed {
            let mut text_label = label(text)
                .family(fonts::BUTTON)
                .size(13.)
                .weight(450.)
                .tracking(-0.1)
                .line_height(18.)
                // Chromium sets the button's Helvetica 1.5px lower in the row.
                .nudge(1.5)
                .color(ink);
            if !pinned {
                text_label = text_label.no_truncate();
            }
            let mut slot = div().relative().min_w_0().child(text_label);
            slot = if on_right {
                slot.mr(px(8.)).ml(px(12.))
            } else {
                slot.ml(px(8.)).mr(px(12.))
            };
            if pinned {
                slot = slot.flex_1();
            }
            button = button.child(slot);
        }
        if !pinned && item.connected {
            let anchor = AnchorBounds::default();
            button = button
                .child(bounds_probe(&anchor))
                .tooltip(Tooltip::anchored(
                    item.label.clone(),
                    anchor,
                    if on_right {
                        Placement::Left
                    } else {
                        Placement::Right
                    },
                ));
        }

        let mut row = div().relative().h(px(RAIL_ITEM_SIZE)).flex_none();
        row = if pinned {
            row.mx(px(RAIL_ITEM_INSET_PINNED))
        } else if on_right {
            row.mr(px(RAIL_ITEM_INSET)).ml(px(RAIL_ITEM_TRAILING))
        } else {
            row.ml(px(RAIL_ITEM_INSET)).mr(px(RAIL_ITEM_TRAILING))
        };
        if entry == RailEntry::Appearance {
            row = row.child(bounds_probe(&self.anchors.appearance));
        }
        row.child(button).into_any_element()
    }

    fn on_rail_click(&mut self, entry: RailEntry, window: &mut Window, cx: &mut Context<Self>) {
        match entry {
            RailEntry::View(view) => {
                self.change_sidebar(|views, collapsed| views.toggle_view(collapsed, view), cx)
            }
            RailEntry::Monitor => {
                self.tabs.open_monitor();
                self.tabs_changed(cx);
            }
            RailEntry::History => self.open_history("", None, window, cx),
            RailEntry::Appearance => {
                let on_right = self.prefs.sidebar_position == Side::Right;
                let position = self
                    .anchors
                    .appearance
                    .get()
                    .map(|bounds| {
                        appearance_menu_point(
                            bounds.origin,
                            bounds.size.width,
                            bounds.size.height,
                            on_right,
                        )
                    })
                    .unwrap_or_default();
                self.menu = Some(ShellMenu::Appearance { position });
                cx.notify();
            }
            RailEntry::Shortcuts => self.open_shortcuts(window, cx),
            RailEntry::Settings => self.open_settings(None, cx),
            RailEntry::Pin => {
                self.prefs.sidebar_rail_pinned = !self.prefs.sidebar_rail_pinned;
                self.prefs_changed(cx);
            }
        }
    }
}

/// Where the appearance menu opens: just past the rail's edge, level with its item.
fn appearance_menu_point(
    origin: Point<Pixels>,
    width: Pixels,
    height: Pixels,
    on_right: bool,
) -> Point<Pixels> {
    let y = origin.y + height / 2.;
    if on_right {
        point(origin.x - px(10.), y)
    } else {
        point(origin.x + width + px(10.), y)
    }
}

/// The connector between the open panel's card and its rail item. Nothing of it shows
/// above or below the card: sliding away from the top, its upper corner comes out from
/// under the card's edge.
fn connector(theme: &Theme, rail_w: f32, pinned: bool, on_right: bool, index: usize) -> AnyElement {
    let inset = if pinned {
        RAIL_ITEM_INSET_PINNED
    } else {
        RAIL_ITEM_INSET
    };
    let shapes = outline::connector(rail_w, inset, index);
    let shapes = if on_right {
        outline::mirror_x(&shapes, rail_w)
    } else {
        shapes
    };
    let theme = *theme;
    div()
        .absolute()
        .top(px(CARD_INSET))
        .bottom(px(CARD_INSET))
        .left(px(-2.))
        .right(px(-2.))
        .overflow_hidden()
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let origin = point(bounds.origin.x + px(2.), bounds.origin.y - px(CARD_INSET));
                    paint_outline(&shapes, origin, &theme, window);
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Paint outlines laid out in CSS pixels from `origin`.
fn paint_outline(shapes: &[Shape], origin: Point<Pixels>, theme: &Theme, window: &mut Window) {
    let p = theme.palette;
    let at = |(x, y): (f32, f32)| point(origin.x + px(x), origin.y + px(y));
    for shape in shapes {
        let mut builder = match shape.paint {
            Paint::Fill => PathBuilder::fill(),
            Paint::Stroke => PathBuilder::stroke(px(1.)),
        };
        for seg in &shape.segs {
            match *seg {
                Seg::Move(x, y) => builder.move_to(at((x, y))),
                Seg::Line(x, y) => builder.line_to(at((x, y))),
                Seg::Quad { ctrl, to } => builder.curve_to(at(to), at(ctrl)),
                Seg::Arc { r, sweep, to } => {
                    builder.arc_to(point(px(r), px(r)), px(0.), false, sweep, at(to))
                }
                Seg::Close => builder.close(),
            }
        }
        let color = match shape.ink {
            Ink::Canvas => p.sidebar,
            Ink::Sheet => p.sidebar_sheet,
            Ink::Edge => p.sidebar_edge,
        };
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_move_the_edge_that_faces_the_panes() {
        let default = DEFAULT_SIDEBAR_WIDTH;
        // Sidebar on the left: the grip is its right edge.
        assert_eq!(keyboard_width("right", 300., false, default), Some(320.));
        assert_eq!(keyboard_width("left", 300., false, default), Some(280.));
        // Sidebar on the right: the grip is its left edge.
        assert_eq!(keyboard_width("right", 300., true, default), Some(280.));
        assert_eq!(keyboard_width("left", 300., true, default), Some(320.));
        assert_eq!(keyboard_width("home", 412., true, default), Some(default));
        assert_eq!(keyboard_width("up", 300., false, default), None);
    }
}
