//! The sidebar's rail (`SidebarRail`, `FlowConnector` and `RailBadge` of
//! `client/src/layout/Sidebar.tsx`, `components/sidebar/RailItem.tsx`): the icons along the
//! window's edge. Its views open the one panel beside it; the buttons under them reach what
//! is not a panel. The rail has no line of its own: it is part of the canvas the sheets sit
//! on, and the chosen view's item grows into the panel's card.
//!
//! What the rail holds and how it answers is `muxus_app::state::sidebar_rail`; the one model
//! of what the sidebar shows is `muxus_app::state::ui::SidebarState`, kept here.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use muxus_app::features::environments::hub::PanelScope;
use muxus_app::features::settings::{SettingsSection, SettingsTarget};
use muxus_app::state::canvas_drop::RailDrag;
use muxus_app::state::flow_geometry::{
    RAIL_ITEM_GAP, RAIL_ITEM_SIZE, RAIL_MOTION_MS, RAIL_PADDING_BOTTOM, RAIL_PADDING_TOP,
    rail_item_inset, rail_item_top, rail_width,
};
use muxus_app::state::rail_outline::{Outline, Seg, carve_half, connector};
use muxus_app::state::sidebar_rail::{
    CONNECTOR_SLIDE_MS, RAIL_LABEL_OFFSET, RailAction, RailCarveEnd, RailEntry, RailItemId,
    appearance_label, badge_text, forwarding_label, panel_fill_share, pin_label, rail_ease,
    rail_entries, rail_items_left_out, rail_key_target, rail_motion_ms, revealed_width,
    roving_view, shown_view, source_control_label, transition, view_meta, view_order,
};
use muxus_app::state::ui::{EnvironmentsScope, ShowsSidebar, SidebarState, SidebarView};
use muxus_app::state::window_prefs;
use muxus_app::state::workspace_layout::ViewKind;
use muxus_ui::color::{hex, lerp};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, Div, ElementId, FocusHandle, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathBuilder, Pixels, Point,
    Render, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{
    ALL_APP_THEMES, ActiveTheme, AppTheme, Mode, Theme, ThemePreferences, theme_for_mode,
};
use muxus_ui::widgets::focus::{KeepFocus, focus_visible};
use muxus_ui::widgets::menu::{self, MenuItem};
use muxus_ui::widgets::{AnchorBounds, Placement, Tooltip, bounds_probe};
use muxus_ui::zoom::unzoom;

use crate::ui::prefs::{Side, ThemeMode};
use crate::ui::shell::{AppShell, ShellMenu};

/// What the window keeps for its sidebar: the model of what the panel shows, and what the
/// rail remembers between frames.
#[derive(Default)]
pub struct RailState {
    /// What the sidebar's panel shows (`state/ui.ts`): the one source of it.
    pub sidebar: SidebarState,
    /// The view that fills the window beside the rail (`fullView`), while it is in front.
    pub full_view: Option<SidebarView>,
    /// Source control is mounted once first shown (`sourceControlOpened`).
    pub source_control_opened: bool,
    /// The item under the pointer.
    hovered: Option<RailItemId>,
    /// The item whose label a click or Escape put away, until the pointer leaves it
    /// (`data-suppressed`).
    suppressed: Option<RailItemId>,
    /// How tall the rail was drawn last, for what a short window leaves out.
    height: Rc<Cell<Option<f32>>>,
    /// The panel's width while its grip is dragged.
    pub drag_width: Option<f32>,
    /// The scope of the workloads hub as last seen, to tell which side changed it.
    hub_scope: PanelScope,
    /// Where each item was drawn (its square, not the label carved beyond it).
    anchors: HashMap<RailItemId, AnchorBounds>,
    focus: HashMap<RailItemId, FocusHandle>,
    /// What holds the rail, and what holds the panel: the keyboard is in the sidebar while
    /// it is in one of them.
    scopes: [Option<FocusHandle>; 2],
    /// The sidebar was on screen in the last frame.
    shown: bool,
    /// Where the connector is on its way to the item it joins.
    connector: Option<Glide>,
    /// The item the connector joined last, and how far it has faded in: 0 gone, 1 there.
    connector_at: Option<usize>,
    connector_shown: Option<Glide>,
    /// The corner of the card beside the rail's first item, on its way between the card's
    /// radius and none.
    corner: Option<Glide>,
    /// The ink of each item and the wash of its row, which take the rail's 160ms to change.
    tints: HashMap<RailItemId, [Tint; 2]>,
    /// How far out of the rail each label is: 0 in, 1 out.
    reveals: HashMap<RailItemId, Glide>,
    /// The view in front, and since when: it settles in as it comes to the front.
    front: Option<(SidebarView, Instant)>,
    /// Since when the view in front fills the window: it grows out of the sidebar it was.
    full_since: Option<Instant>,
}

/// A value on its way to where it belongs, as a CSS transition moves a property: from
/// where it was when it was sent somewhere else.
#[derive(Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    since: Instant,
    /// The curve it moves along: the rail's, unless the client names another.
    ease: fn(f32) -> f32,
}

// Every one of these is told the time (`muxus_ui::clock::now`): none reads a clock of its
// own, so a test sets how far each has come.
impl Glide {
    fn at_rest(value: f32, now: Instant) -> Self {
        Self::at_rest_on(value, rail_ease, now)
    }

    fn at_rest_on(value: f32, ease: fn(f32) -> f32, now: Instant) -> Self {
        Self {
            from: value,
            to: value,
            since: now,
            ease,
        }
    }

    /// Where the value is at `now`, and whether it is still on its way.
    fn at(&self, now: Instant, duration_ms: f32) -> (f32, bool) {
        let elapsed = now.saturating_duration_since(self.since).as_secs_f32() * 1000.;
        transition(self.from, self.to, elapsed, duration_ms, self.ease)
    }

    /// Head for `to` from wherever the value is at `now`.
    fn head_for(&mut self, to: f32, now: Instant, duration_ms: f32) {
        if self.to != to {
            let (from, _) = self.at(now, duration_ms);
            *self = Self {
                from,
                to,
                since: now,
                ease: self.ease,
            };
        }
    }
}

/// A color on its way to another, as a CSS transition moves it: from what shows when
/// another is asked for (`transition: color RAIL_MOTION` of an item, `background-color
/// RAIL_MOTION` of its row).
#[derive(Clone, Copy)]
struct Tint {
    from: Hsla,
    to: Hsla,
    along: Glide,
}

impl Tint {
    fn at_rest(color: Hsla, now: Instant) -> Self {
        Self {
            from: color,
            to: color,
            along: Glide::at_rest(1., now),
        }
    }

    /// What shows at `now`, and whether it is still on its way.
    fn at(&self, now: Instant, duration_ms: f32) -> (Hsla, bool) {
        let (along, moving) = self.along.at(now, duration_ms);
        if moving {
            (lerp(self.from, self.to, along), true)
        } else {
            (self.to, false)
        }
    }

    fn head_for(&mut self, to: Hsla, now: Instant, duration_ms: f32) {
        if self.to != to {
            let (from, _) = self.at(now, duration_ms);
            let mut along = Glide::at_rest(0., now);
            along.head_for(1., now, duration_ms);
            *self = Self { from, to, along };
        }
    }
}

impl RailState {
    /// The focus around the rail.
    pub fn rail_scope(&mut self, cx: &mut App) -> FocusHandle {
        self.scopes[0]
            .get_or_insert_with(|| cx.focus_handle().tab_stop(false))
            .clone()
    }

    /// The focus around the panel.
    pub fn panel_scope(&mut self, cx: &mut App) -> FocusHandle {
        self.scopes[1]
            .get_or_insert_with(|| cx.focus_handle().tab_stop(false))
            .clone()
    }

    /// Where an item of the rail was drawn last.
    pub fn item_bounds(&self, id: RailItemId) -> Option<Bounds<Pixels>> {
        self.anchors.get(&id).and_then(|anchor| anchor.get())
    }

    /// Since when the view in front is in front, for the way it settles in.
    pub fn front_since(&self) -> Option<Instant> {
        self.front.map(|(_, since)| since)
    }

    /// How far the panel that fills the window has grown out of the sidebar it was, and
    /// whether it still grows (`panel_fill_share`); grown where no panel fills it.
    pub fn fill_share(&self, now: Instant, reduce_motion: bool) -> (f32, bool) {
        self.full_since.map_or((1., false), |since| {
            let elapsed = now.saturating_duration_since(since).as_secs_f32() * 1000.;
            panel_fill_share(elapsed, reduce_motion)
        })
    }

    /// The radius of the card's corner beside the rail's first item, on its way to `to`
    /// (`transition: border-radius 200ms` of the card), and whether it is still on its way.
    pub fn card_corner(&mut self, to: f32, now: Instant, duration_ms: f32) -> (f32, bool) {
        let corner = self.corner.get_or_insert_with(|| Glide::at_rest(to, now));
        corner.head_for(to, now, duration_ms);
        corner.at(now, duration_ms)
    }

    /// What of the rail is on its way at `now`, for a test: the ink of `id` with whether
    /// it changes, how far the connector has faded in, and the card's corner.
    #[cfg(test)]
    pub(crate) fn in_motion(&self, id: RailItemId, now: Instant, reduce: bool) -> RailMotion {
        use muxus_app::state::sidebar_rail::CARD_CORNER_MS;
        let item = rail_motion_ms(RAIL_MOTION_MS as f32, reduce);
        RailMotion {
            ink: self.tints.get(&id).map(|tints| tints[0].at(now, item)),
            connector: self.connector_shown.map(|shown| shown.at(now, item)),
            corner: self
                .corner
                .map(|corner| corner.at(now, rail_motion_ms(CARD_CORNER_MS, reduce))),
        }
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct RailMotion {
    pub ink: Option<(Hsla, bool)>,
    pub connector: Option<(f32, bool)>,
    pub corner: Option<(f32, bool)>,
}

/// A rail item on its way to the pane canvas or a tab strip (`beginRailDrag` of
/// `components/sidebar/rail-drag.ts`): what opens where it is dropped
/// (`muxus_app::state::canvas_drop::CanvasDrag::Rail`).
#[derive(Clone, Debug, PartialEq)]
pub struct DraggedRailItem {
    pub drag: RailDrag,
    pub label: SharedString,
    pub icon: &'static str,
}

/// What follows the pointer while a rail item is dragged.
pub struct DraggedRailItemView(DraggedRailItem);

impl Render for DraggedRailItemView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        div()
            .flex()
            .items_center()
            .h(px(RAIL_ITEM_SIZE))
            .pr(px(12.))
            .rounded(px(6.))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.sidebar_edge)
            .opacity(0.9)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(RAIL_ITEM_SIZE))
                    .child(icon(self.0.icon, 20., p.primary.main)),
            )
            .child(rail_label(self.0.label.clone(), p.text.primary))
    }
}

/// The name beside an item's icon (13px at weight 450, a little tight).
fn rail_label(text: impl Into<SharedString>, ink: Hsla) -> muxus_ui::label::Label {
    label(text)
        .size(13.)
        .weight(450.)
        .tracking(-0.1)
        .line_height(15.)
        .color(ink)
}

/// The count on an icon's corner (`RailBadge`).
struct CornerCount {
    text: String,
    bg: Hsla,
    ink: Hsla,
}

/// One item as it is drawn.
struct Item {
    entry: RailEntry,
    /// What the item says carved beside it, and to the pointer resting on it.
    label: String,
    /// What it says while the labels are pinned, when that is shorter.
    short: Option<&'static str>,
    icon: &'static str,
    /// Joined to the open panel.
    connected: bool,
    /// What it leads to is in front.
    active: bool,
    badge: Option<CornerCount>,
    drag: Option<RailDrag>,
    /// Whether Tab stops here: every button, and one of the views.
    tab_stop: bool,
}

fn item_key(id: RailItemId) -> &'static str {
    match id {
        RailItemId::View(view) => view.as_str(),
        RailItemId::Button(RailAction::Monitor) => "monitor",
        RailItemId::Button(RailAction::History) => "history",
        RailItemId::Button(RailAction::Appearance) => "appearance",
        RailItemId::Button(RailAction::Shortcuts) => "shortcuts",
        RailItemId::Button(RailAction::Settings) => "settings",
        RailItemId::Button(RailAction::Pin) => "pin",
    }
}

fn hub_scope(scope: &Option<EnvironmentsScope>) -> PanelScope {
    match scope {
        None => PanelScope::Closed,
        Some(EnvironmentsScope { host_key: None }) => PanelScope::All,
        Some(EnvironmentsScope {
            host_key: Some(key),
        }) => PanelScope::Host(key.clone()),
    }
}

fn model_scope(scope: &PanelScope) -> Option<EnvironmentsScope> {
    match scope {
        PanelScope::Closed => None,
        PanelScope::All => Some(EnvironmentsScope::default()),
        PanelScope::Host(key) => Some(EnvironmentsScope {
            host_key: Some(key.clone()),
        }),
    }
}

impl AppShell {
    pub fn sidebar_on_right(&self) -> bool {
        self.prefs.sidebar_position == Side::Right
    }

    /// `sidebarRailPinned`: the rail shows the names beside its icons.
    pub fn rail_pinned(&self) -> bool {
        window_prefs::sidebar_rail_pinned(&self.prefs)
    }

    /// The views on the rail (`useViewOrder`).
    pub fn rail_views(&self) -> Vec<SidebarView> {
        view_order(window_prefs::source_control_enabled(&self.prefs))
    }

    /// The view the panel shows: a view taken off the rail leaves the hosts in its place.
    pub fn sidebar_view(&self) -> SidebarView {
        shown_view(&self.rail_views(), self.rail.sidebar.sidebar_view)
    }

    /// A view was asked for or put away: asking for one brings a hidden sidebar back.
    pub fn sidebar_asked(&mut self, shows: ShowsSidebar, cx: &mut Context<Self>) {
        if shows.0 && self.prefs.sidebar_collapsed {
            self.prefs.sidebar_collapsed = false;
            self.prefs_changed(cx);
        }
        cx.notify();
    }

    /// `setSidebarView`: bring a view to the front.
    pub fn set_sidebar_view(&mut self, view: SidebarView, cx: &mut Context<Self>) {
        let shows = self.rail.sidebar.set_sidebar_view(view);
        self.sidebar_asked(shows, cx);
    }

    /// `toggleSidebarView`: the rail's click.
    pub fn toggle_sidebar_view(&mut self, view: SidebarView, cx: &mut Context<Self>) {
        let shows = self.rail.sidebar.toggle_sidebar_view(view);
        self.sidebar_asked(shows, cx);
    }

    /// Let the view in front fill the window beside the rail, or give the room back
    /// (`setFull` of `Sidebar.tsx`, the panels' `PanelFillButton`).
    pub fn set_sidebar_full(&mut self, full: bool, cx: &mut Context<Self>) {
        self.rail.full_view = full.then(|| self.sidebar_view());
        cx.notify();
    }

    /// Whether the view in front fills the window.
    pub fn sidebar_full(&self) -> bool {
        self.rail.sidebar.sidebar_panel_open && self.rail.full_view == Some(self.sidebar_view())
    }

    /// The themes the preferences remember for the two modes.
    pub fn theme_preferences(&self) -> ThemePreferences {
        ThemePreferences::from_saved(
            Some(window_prefs::light_theme(&self.prefs)),
            Some(window_prefs::dark_theme(&self.prefs)),
        )
    }

    /// The theme the preferences choose; none while the system chooses between two
    /// (`appearance` in `Sidebar.tsx`).
    fn chosen_theme(&self) -> Option<&'static AppTheme> {
        let mode = match self.prefs.theme_mode {
            ThemeMode::Os => return None,
            ThemeMode::Light => Mode::Light,
            ThemeMode::Dark => Mode::Dark,
        };
        Some(theme_for_mode(&self.theme_preferences(), mode))
    }

    /// The appearance menu's choice: a theme, which also chooses its mode and leaves the
    /// other mode's theme alone (`themePreference`), or the system's.
    pub fn choose_theme(
        &mut self,
        theme: Option<&'static AppTheme>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        match theme {
            None => self.prefs.theme_mode = ThemeMode::Os,
            Some(theme) => match theme.mode {
                Mode::Light => {
                    self.prefs.theme_mode = ThemeMode::Light;
                    window_prefs::set_light_theme(&mut self.prefs, theme.id.as_str());
                }
                Mode::Dark => {
                    self.prefs.theme_mode = ThemeMode::Dark;
                    window_prefs::set_dark_theme(&mut self.prefs, theme.id.as_str());
                }
            },
        }
        self.apply_theme(window, cx);
        self.prefs_changed(cx);
    }

    /// Bring what follows the sidebar's model in line with it, before a frame is drawn.
    pub fn sync_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.sidebar_view();
        let open = self.rail.sidebar.sidebar_panel_open;
        // Changing views or closing the panel always ends the overlay.
        if !(open && self.rail.full_view == Some(view)) {
            self.rail.full_view = None;
        }
        // A panel grows from the frame it fills the window in (`muxus-panel-fill`).
        match self.rail.full_view {
            Some(_) => {
                let now = muxus_ui::clock::now(cx);
                self.rail.full_since.get_or_insert(now);
            }
            None => self.rail.full_since = None,
        }
        if open && view == SidebarView::SourceControl {
            self.rail.source_control_opened = true;
        }
        // The workloads hub reads its hosts while its panel is open, and the hosts' rows, their
        // menu and the launcher open it there: it follows the model, and the model follows it.
        if let Some(hub) = self.environments_hub(cx) {
            let was_open = self.rail.hub_scope.is_open();
            let seen = hub.read(cx).panel().clone();
            if seen != self.rail.hub_scope {
                let shows = self.rail.sidebar.set_environments_panel(model_scope(&seen));
                self.rail.hub_scope = seen;
                if shows.0 && self.prefs.sidebar_collapsed {
                    self.prefs.sidebar_collapsed = false;
                    self.prefs_changed(cx);
                }
            }
            let wanted = hub_scope(&self.rail.sidebar.environments_panel);
            if wanted != self.rail.hub_scope {
                self.rail.hub_scope = wanted.clone();
                hub.update(cx, |hub, cx| hub.set_panel(wanted, cx));
            }
            // Closed, the panel lets go of the hosts it dialed (`release_dials`) and of what
            // they still ask.
            if was_open && !self.rail.hub_scope.is_open() {
                self.close_prompts_under(crate::ui::environments::ENVIRONMENT_PROMPTS, cx);
            }
        }
        self.sync_forwarding_panel(cx);
        // A view settles in when it comes to the front (`muxus-sidebar-view`).
        let front = self
            .rail
            .sidebar
            .sidebar_panel_open
            .then(|| self.sidebar_view());
        if self.rail.front.map(|(view, _)| view) != front {
            let now = muxus_ui::clock::now(cx);
            self.rail.front = front.map(|view| (view, now));
        }
        // The keyboard returns to the active tab when the sidebar that had it goes away
        // (`AppShell.tsx`: nothing has the focus once the sidebar is unmounted).
        let shown = self.show_sidebar();
        if self.rail.shown && !shown {
            let in_sidebar = self.rail.rail_scope(cx).contains_focused(window, cx)
                || self.rail.panel_scope(cx).contains_focused(window, cx);
            if in_sidebar || window.focused(cx).is_none() {
                window.focus(&self.body_focus, cx);
                self.focused_tab = None;
            }
        }
        self.rail.shown = shown;
    }

    /// The keyboard focus of an item of the rail.
    pub fn rail_focus(&mut self, id: RailItemId, cx: &mut Context<Self>) -> FocusHandle {
        self.rail
            .focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    /// A click on an item, or Enter or Space with the keyboard on it.
    pub fn rail_item_clicked(
        &mut self,
        id: RailItemId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The label carved beside the item has answered: it goes until the pointer leaves.
        self.rail.suppressed = Some(id);
        match id {
            RailItemId::View(view) => self.toggle_sidebar_view(view, cx),
            RailItemId::Button(RailAction::Monitor) => self.open_host_monitor(cx),
            RailItemId::Button(RailAction::History) => self.open_history("", None, window, cx),
            RailItemId::Button(RailAction::Appearance) => {
                self.menu = Some(ShellMenu::RailAppearance);
            }
            RailItemId::Button(RailAction::Shortcuts) => self.open_shortcuts(window, cx),
            RailItemId::Button(RailAction::Settings) => self.open_settings(None, cx),
            RailItemId::Button(RailAction::Pin) => {
                let pinned = self.rail_pinned();
                window_prefs::set_sidebar_rail_pinned(&mut self.prefs, !pinned);
                self.prefs_changed(cx);
            }
        }
        cx.notify();
    }

    /// The host monitor (`openMonitor`): the window's one monitor tab, opened if there is
    /// none. What the tab shows is the monitor's own (`ViewKind::Monitor`).
    pub fn open_host_monitor(&mut self, cx: &mut Context<Self>) {
        self.tabs.open_monitor();
        self.tabs_changed(cx);
    }

    /// What the rail leaves out because the window is too short for all of it
    /// (`useRailItemsLeftOut`); nothing until the rail has been drawn once.
    pub fn rail_left_out(&self) -> &'static [RailAction] {
        let height = self.rail.height.get().unwrap_or(f32::INFINITY);
        rail_items_left_out(height, self.rail_views().len())
    }

    /// The items of the rail's two groups as they are drawn now.
    fn rail_items(&self, views: &[SidebarView], theme: &Theme) -> (Vec<Item>, Vec<Item>) {
        let p = theme.palette;
        let view = self.sidebar_view();
        let connected = self.rail.sidebar.sidebar_panel_open.then_some(view);
        let (upper, lower) = rail_entries(views, connected, self.rail_left_out());
        let roving = roving_view(views, connected);
        let pinned = self.rail_pinned();
        let chosen = self.chosen_theme();
        let monitor_active = self
            .tabs
            .active_tab()
            .is_some_and(|tab| tab.view == Some(ViewKind::Monitor));
        let appearance_open = matches!(self.menu, Some(ShellMenu::RailAppearance));
        let item = |entry: RailEntry| match entry.id {
            RailItemId::View(view) => {
                let meta = view_meta(view);
                let (label, badge) = match view {
                    SidebarView::Forwarding => (
                        forwarding_label(&self.forwards),
                        badge_text(self.forwards.total).map(|text| {
                            let tone = if self.forwards.warns() {
                                p.warning
                            } else {
                                p.success
                            };
                            CornerCount {
                                text,
                                bg: tone.main,
                                ink: tone.contrast_text,
                            }
                        }),
                    ),
                    // The changed files of the session the window follows
                    // (`useSourceControlCount`).
                    SidebarView::SourceControl => {
                        let changes = self.source_control_count();
                        (
                            source_control_label(changes),
                            badge_text(changes).map(|text| CornerCount {
                                text,
                                bg: p.primary.main,
                                ink: p.primary.contrast_text,
                            }),
                        )
                    }
                    _ => (meta.label.to_string(), None),
                };
                Item {
                    entry,
                    label,
                    short: Some(meta.label),
                    icon: meta.icon,
                    connected: connected == Some(view),
                    active: false,
                    badge,
                    drag: Some(meta.drag),
                    tab_stop: roving == Some(view),
                }
            }
            RailItemId::Button(button) => {
                let (label, short, icon, active, drag): (String, Option<&'static str>, _, _, _) =
                    match button {
                        RailAction::Monitor => (
                            "Host monitor".into(),
                            None,
                            "MonitorHeartOutlined",
                            monitor_active,
                            Some(RailDrag::Monitor),
                        ),
                        RailAction::History => (
                            "Session history".into(),
                            None,
                            "HistoryOutlined",
                            false,
                            None,
                        ),
                        RailAction::Appearance => (
                            appearance_label(chosen.map(|theme| theme.name)),
                            Some("Appearance"),
                            match self.prefs.theme_mode {
                                ThemeMode::Light => "LightModeOutlined",
                                ThemeMode::Os => "BrightnessAutoOutlined",
                                ThemeMode::Dark => "DarkModeOutlined",
                            },
                            appearance_open,
                            None,
                        ),
                        RailAction::Shortcuts => (
                            "Keyboard shortcuts".into(),
                            None,
                            "KeyboardOutlined",
                            false,
                            None,
                        ),
                        RailAction::Settings => {
                            ("Settings".into(), None, "SettingsOutlined", false, None)
                        }
                        RailAction::Pin => (
                            pin_label(pinned).into(),
                            None,
                            if pinned { "PushPin" } else { "PushPinOutlined" },
                            false,
                            None,
                        ),
                    };
                Item {
                    entry,
                    label,
                    short,
                    icon,
                    connected: false,
                    active,
                    badge: None,
                    drag,
                    tab_stop: true,
                }
            }
        };
        (
            upper.into_iter().map(item).collect(),
            lower.into_iter().map(item).collect(),
        )
    }

    /// The rail, along the window's edge on the sidebar's side. It is drawn over the row it
    /// stands in, so that a label carved out of it lies over the panel and the panes.
    pub fn render_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.sidebar_on_right();
        let pinned = self.rail_pinned();
        let views = self.rail_views();
        let view = self.sidebar_view();
        let (upper, lower) = self.rail_items(&views, &theme);
        let scope = self.rail.rail_scope(cx);

        // A press on the rail leaves the keyboard where it is (`keepFocusOnPress`).
        let mut rail = div()
            .id("sidebar-rail")
            .track_focus(&scope)
            .keep_focus_on_press()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(rail_width(pinned)))
            .flex()
            .flex_col()
            .gap(px(RAIL_ITEM_GAP))
            .pt(px(RAIL_PADDING_TOP))
            .pb(px(RAIL_PADDING_BOTTOM));
        // The pixel on the panel's side is the one the open panel's card draws its edge in.
        rail = if on_right {
            rail.right_0().pl(px(1.))
        } else {
            rail.left_0().pr(px(1.))
        };
        // How tall the rail is, for what a short window leaves out of it.
        let height = self.rail.height.clone();
        rail = rail.child(
            canvas(
                move |bounds, window, _| {
                    let measured = unzoom(bounds.size.height);
                    if height.get() != Some(measured) {
                        height.set(Some(measured));
                        window.request_animation_frame();
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        );
        let joined = self
            .rail
            .sidebar
            .sidebar_panel_open
            .then(|| views.iter().position(|entry| *entry == view))
            .flatten();
        // The connector fades in as the panel opens and out as it closes
        // (`opacity 160ms ease` of `Connector`).
        let now = muxus_ui::clock::now(cx);
        let fade = rail_motion_ms(RAIL_MOTION_MS as f32, cx.reduce_motion());
        let there = if joined.is_some() { 1. } else { 0. };
        let shown = self
            .rail
            .connector_shown
            .get_or_insert_with(|| Glide::at_rest_on(there, muxus_ui::color::ease, now));
        shown.head_for(there, now, fade);
        let (opacity, fading) = shown.at(now, fade);
        if fading {
            window.request_animation_frame();
        }
        let mut shift = 0.;
        if let Some(index) = joined {
            // The connector slides from the item it joined to the one it joins now
            // (`transform 260ms` of `Connector`); it starts where the panel opens.
            let top = rail_item_top(index);
            let glide = self
                .rail
                .connector
                .get_or_insert_with(|| Glide::at_rest(top, now));
            let lasts = rail_motion_ms(CONNECTOR_SLIDE_MS, cx.reduce_motion());
            glide.head_for(top, now, lasts);
            let (at, sliding) = glide.at(now, lasts);
            if sliding {
                window.request_animation_frame();
            }
            shift = at - top;
            self.rail.connector_at = Some(index);
        } else {
            self.rail.connector = None;
            // The card is gone with the panel: one that comes back has its corners at once.
            self.rail.corner = None;
        }
        let drawn = joined.or(self.rail.connector_at).filter(|_| opacity > 0.);
        if let Some(index) = drawn {
            let outline = connector(index, pinned);
            let mirror = on_right.then(|| rail_width(pinned));
            let (sheet, edge) = (
                p.sidebar_sheet.opacity(opacity),
                p.sidebar_edge.opacity(opacity),
            );
            rail = rail.child(
                canvas(
                    |_, _, _| {},
                    move |mut bounds, _, window, _| {
                        bounds.origin.y += px(shift);
                        paint_outline(&outline, bounds, mirror, sheet, edge, window)
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
        for item in upper {
            rail = rail.child(self.render_rail_item(item, &views, &theme, window, cx));
        }
        rail = rail.child(div().flex_1().min_h(px(RAIL_ITEM_GAP)));
        for item in lower {
            rail = rail.child(self.render_rail_item(item, &views, &theme, window, cx));
        }
        rail.into_any_element()
    }

    fn render_rail_item(
        &mut self,
        item: Item,
        views: &[SidebarView],
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let id = item.entry.id;
        let now = muxus_ui::clock::now(cx);
        let on_right = self.sidebar_on_right();
        let pinned = self.rail_pinned();
        let focus = self.rail_focus(id, cx).tab_stop(item.tab_stop);
        let anchor = self.rail.anchors.entry(id).or_default().clone();
        let hovered = self.rail.hovered == Some(id);
        let keyboard = focus_visible(&focus, window);
        let suppressed = self.rail.suppressed == Some(id);
        // Nothing can be carved where the connector already is, nor while the labels are
        // pinned open beside the icons.
        let carved = !pinned && !item.connected;
        let joined = !pinned && item.connected;
        let lit = item.active || item.connected;
        let revealed = carved && !suppressed && (hovered || keyboard);
        // The label comes out of the rail and goes back in over the rail's 160ms; joined
        // or pinned there is nothing to come out, at once (`RailItem.tsx`).
        let reveal = if carved {
            let glide = self
                .rail
                .reveals
                .entry(id)
                .or_insert_with(|| Glide::at_rest(0., now));
            let lasts = rail_motion_ms(RAIL_MOTION_MS as f32, cx.reduce_motion());
            glide.head_for(if revealed { 1. } else { 0. }, now, lasts);
            let (reveal, moving) = glide.at(now, lasts);
            if moving {
                window.request_animation_frame();
            }
            reveal
        } else {
            self.rail.reveals.remove(&id);
            0.
        };
        let out = reveal > 0.;
        let ink = if lit {
            p.primary.main
        } else if hovered || keyboard {
            p.text.primary
        } else {
            p.text.secondary
        };
        let highlight = if hovered {
            if item.connected {
                None
            } else if item.active {
                Some(p.action.selected)
            } else {
                Some(p.action.hover)
            }
        } else {
            (item.active && !item.connected).then_some(p.action.selected)
        };
        // `transition: color RAIL_MOTION` of the item, `background-color RAIL_MOTION` of its
        // row: neither changes from one frame to the next.
        let lasts = rail_motion_ms(RAIL_MOTION_MS as f32, cx.reduce_motion());
        let wash = highlight.unwrap_or_else(|| p.action.hover.opacity(0.));
        let tints = self
            .rail
            .tints
            .entry(id)
            .or_insert_with(|| [Tint::at_rest(ink, now), Tint::at_rest(wash, now)]);
        tints[0].head_for(ink, now, lasts);
        tints[1].head_for(wash, now, lasts);
        let ((ink, inking), (wash, washing)) = (tints[0].at(now, lasts), tints[1].at(now, lasts));
        if inking || washing {
            window.request_animation_frame();
        }

        let key = item_key(id);
        let mut button = div()
            .id(ElementId::Name(format!("rail-item-{key}").into()))
            .track_focus(&focus)
            .absolute()
            .top_0()
            .bottom_0()
            .flex()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer();
        button = match (pinned, on_right) {
            (true, _) => button.left_0().right_0(),
            (false, false) => button.left_0(),
            (false, true) => button.right_0(),
        };
        if on_right {
            button = button.flex_row_reverse();
        }
        let name = (pinned || out).then(|| {
            let text = match item.short {
                Some(short) if pinned => short.to_string(),
                _ => item.label.clone(),
            };
            rail_label(text, ink)
        });
        if !pinned {
            // As wide as the icon and the label with its margins, up to what the item's
            // `max-width` has reached on its way.
            let content = name.as_ref().map_or(RAIL_ITEM_SIZE, |name| {
                RAIL_ITEM_SIZE + 8. + name.natural_width(window) + 12.
            });
            button = button.w(px(revealed_width(content, reveal)));
        }
        // A press leaves the keyboard where it is; an item that can be dragged needs the
        // press of the main button (`keepFocusOnPress`).
        button = if item.drag.is_some() {
            button.keep_focus_on_secondary_press()
        } else {
            button.keep_focus_on_press()
        };
        if out {
            let (above, below) = (item.entry.above, item.entry.below);
            // `--rail-surface-opacity`.
            let (fill, edge) = (p.sidebar.opacity(reveal), p.sidebar_edge.opacity(reveal));
            button = button.child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        paint_carve(above, below, bounds, on_right, fill, edge, window)
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        }
        // The highlighted row, and the ring the keyboard draws around it rather than around
        // the label carved beyond the rail.
        let mut row = div().absolute().inset_0().rounded(px(6.)).bg(wash);
        if keyboard {
            row = row.border_2().border_color(p.primary.main);
        }
        button = button.child(row);
        let mut glyph = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(RAIL_ITEM_SIZE))
            .child(icon(item.icon, 20., ink));
        if let Some(badge) = &item.badge {
            glyph = glyph.child(
                div()
                    .absolute()
                    .top(px(2.))
                    .right(px(1.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .rounded(px(7.))
                    .bg(badge.bg)
                    .child(
                        label(badge.text.clone())
                            .size(9.)
                            .weight(600.)
                            .line_height(14.)
                            .color(badge.ink)
                            .no_truncate(),
                    ),
            );
        }
        button = button.child(glyph);
        if let Some(text) = name {
            let mut name = div().relative().flex().items_center().min_w_0();
            name = if on_right {
                name.mr(px(8.)).ml(px(12.)).justify_end()
            } else {
                name.ml(px(8.)).mr(px(12.))
            };
            name = if pinned {
                name.flex_1().child(text)
            } else {
                // On its way the label fades in and slides the last pixels into place
                // (`--rail-label-opacity`, `--rail-label-offset`); what the item is not yet
                // wide enough for is cut off.
                let offset = RAIL_LABEL_OFFSET * (1. - reveal);
                let name = name
                    .flex_none()
                    .opacity(reveal)
                    .left(px(if on_right { -offset } else { offset }))
                    .child(text.no_truncate());
                // The label keeps its width and its place beside the icon; the item shows
                // as much of it as it is wide.
                let clip = div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .items_center()
                    .overflow_hidden();
                if on_right {
                    clip.justify_end().child(name)
                } else {
                    clip.child(name)
                }
            };
            button = button.child(name);
        }

        let views_for_keys = views.to_vec();
        button = button
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.rail.hovered = Some(id);
                } else {
                    if this.rail.hovered == Some(id) {
                        this.rail.hovered = None;
                    }
                    // Leaving releases a label that a click or Escape put away.
                    if this.rail.suppressed == Some(id) {
                        this.rail.suppressed = None;
                    }
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.rail_item_clicked(id, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    // Puts the carved label away; the key goes on to whatever else wants it.
                    if this.rail.suppressed != Some(id) {
                        this.rail.suppressed = Some(id);
                        cx.notify();
                    }
                    return;
                }
                // Arrow keys move between the views and bring the one they land on to the
                // front; the keyboard goes with it and stays on the rail.
                let RailItemId::View(view) = id else {
                    return;
                };
                let Some(target) = rail_key_target(&views_for_keys, view, key) else {
                    return;
                };
                cx.stop_propagation();
                this.set_sidebar_view(target, cx);
                let focus = this.rail_focus(RailItemId::View(target), cx);
                window.focus(&focus, cx);
            }));
        if joined && !suppressed {
            // The joined item names itself the ordinary way.
            button = button.tooltip(Tooltip::anchored(
                item.label.clone(),
                anchor.clone(),
                if on_right {
                    Placement::Left
                } else {
                    Placement::Right
                },
            ));
        }
        if let Some(drag) = item.drag {
            let dragged = DraggedRailItem {
                drag,
                label: item.label.clone().into(),
                icon: item.icon,
            };
            button = button.on_drag(dragged, |dragged, _, _, cx| {
                cx.new(|_| DraggedRailItemView(dragged.clone()))
            });
        }

        let inset = rail_item_inset(pinned);
        // Unpinned, the item leaves 5px to the rail's edge, where its label is carved out.
        let away = if pinned { inset } else { 5. };
        let mut slot = div()
            .relative()
            .flex_none()
            .h(px(RAIL_ITEM_SIZE))
            .child(bounds_probe(&anchor))
            .child(button);
        slot = if on_right {
            slot.mr(px(inset)).ml(px(away))
        } else {
            slot.ml(px(inset)).mr(px(away))
        };
        slot.into_any_element()
    }

    /// The appearance menu (`Menu` of `SidebarRail`): the system's choice, the eight themes
    /// and the way to their settings. It opens just past the rail's edge, level with its item.
    pub fn render_rail_appearance_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.sidebar_on_right();
        let chosen = self.chosen_theme();
        let shell = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            let _ = shell.update(cx, |this, cx| this.close_menu(cx));
        };
        // The column of the icons, 8px wider here: the previews are wider than an icon.
        let column = |content: AnyElement| {
            div()
                .flex()
                .flex_none()
                .min_w(px(menu::ICON_COLUMN))
                .mr(px(8.))
                .child(content)
        };
        let check_size = theme.typography.px_to_rem(20.);
        let check = move || icon("Check", check_size, p.primary.main);
        let mode_icon = |mode: Mode| match mode {
            Mode::Light => "LightModeOutlined",
            Mode::Dark => "DarkModeOutlined",
        };
        // A theme's row is at least this wide (its name has 100px), and so is the menu.
        let row_width = 2. * menu::ITEM_PADDING_X
            + menu::ICON_COLUMN
            + 8.
            + 100.
            + if chosen.is_some() { check_size } else { 0. };
        let mut paper: Div =
            menu::paper(&theme).min_w(px(row_width + 2. * menu::LIST_PADDING + 2.));
        let mut system = MenuItem::new("appearance-system", "System")
            .leading(column(
                icon("BrightnessAutoOutlined", menu::ICON_SIZE, p.action.active).into_any_element(),
            ))
            .selected(chosen.is_none())
            .on_click(cx.listener(|this, _, window, cx| this.choose_theme(None, window, cx)));
        if chosen.is_none() {
            system = system.trailing(check());
        }
        paper = paper.child(system).child(menu::menu_divider(&theme));
        for id in ALL_APP_THEMES.iter().map(|entry| entry.id) {
            let entry = id.theme();
            let selected = chosen.is_some_and(|chosen| chosen.id == id);
            let preview = div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(24.))
                .rounded(px(6.))
                .bg(hex(entry.sheet))
                .border_1()
                .border_color(hex(entry.sidebar_edge))
                .child(icon(mode_icon(entry.mode), 16., hex(entry.primary)));
            let mut row = MenuItem::new(
                ElementId::Name(format!("appearance-{}", id.as_str()).into()),
                entry.name,
            )
            .leading(column(preview.into_any_element()))
            .selected(selected)
            .on_click(
                cx.listener(move |this, _, window, cx| this.choose_theme(Some(entry), window, cx)),
            );
            if selected {
                row = row.trailing(check());
            }
            paper = paper.child(row);
        }
        paper = paper.child(menu::menu_divider(&theme)).child(
            MenuItem::new("appearance-settings", "Theme settings…")
                .leading(column(
                    icon("SettingsOutlined", menu::ICON_SIZE, p.action.active).into_any_element(),
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    this.open_settings(
                        Some(SettingsTarget::section(SettingsSection::Appearance)),
                        cx,
                    );
                })),
        );

        // Centered on its item, 10px past it (`anchorOrigin` center, the paper's margin).
        let short = menu::short_window(window);
        let (item_height, divider) = if short {
            (
                menu::ITEM_MIN_HEIGHT_SHORT,
                2. * menu::DIVIDER_MARGIN_Y_SHORT + 1.,
            )
        } else {
            (menu::ITEM_MIN_HEIGHT, 2. * menu::DIVIDER_MARGIN_Y + 1.)
        };
        let rows = (ALL_APP_THEMES.len() + 2) as f32;
        let height = 2. * (menu::LIST_PADDING + 1.) + rows * item_height + 2. * divider;
        let anchor = self
            .rail
            .item_bounds(RailItemId::Button(RailAction::Appearance))
            .unwrap_or_default();
        let top = anchor.center().y - px(height / 2.);
        let (position, corner) = if on_right {
            (
                point(anchor.left() - px(10.), top),
                muxus_ui::gpui_kit::Anchor::TopRight,
            )
        } else {
            (
                point(anchor.right() + px(10.), top),
                muxus_ui::gpui_kit::Anchor::TopLeft,
            )
        };
        menu::popup_at(position, corner, dismiss, paper).into_any_element()
    }
}

/// CSS pixels of an outline to where they are painted: from `origin`, mirrored in a box
/// `mirror` px wide for a rail on the right.
fn place(origin: Point<Pixels>, mirror: Option<f32>, at: (f32, f32)) -> Point<Pixels> {
    let x = match mirror {
        Some(width) => width - at.0,
        None => at.0,
    };
    point(origin.x + px(x), origin.y + px(at.1))
}

fn trace(steps: &[Seg], builder: &mut PathBuilder, origin: Point<Pixels>, mirror: Option<f32>) {
    /// How far a cubic curve's handles reach along the tangents of a quarter circle.
    const QUARTER: f32 = 0.552_284_8;
    let mut at = (0., 0.);
    for step in steps {
        match *step {
            Seg::Move(x, y) => builder.move_to(place(origin, mirror, (x, y))),
            Seg::Line(x, y) => builder.line_to(place(origin, mirror, (x, y))),
            Seg::Quad { ctrl, to } => {
                builder.curve_to(place(origin, mirror, to), place(origin, mirror, ctrl))
            }
            Seg::Quarter { corner, to } => {
                let toward = |from: (f32, f32)| {
                    (
                        from.0 + (corner.0 - from.0) * QUARTER,
                        from.1 + (corner.1 - from.1) * QUARTER,
                    )
                };
                builder.cubic_bezier_to(
                    place(origin, mirror, to),
                    place(origin, mirror, toward(at)),
                    place(origin, mirror, toward(to)),
                );
            }
        }
        at = step.end();
    }
}

/// Fill an outline's shape, then draw its line a pixel wide.
fn paint_outline(
    outline: &Outline,
    bounds: Bounds<Pixels>,
    mirror: Option<f32>,
    fill: Hsla,
    edge: Hsla,
    window: &mut Window,
) {
    let mut shape = PathBuilder::fill();
    trace(&outline.shape(), &mut shape, bounds.origin, mirror);
    shape.close();
    if let Ok(path) = shape.build() {
        window.paint_path(path, fill);
    }
    let mut line = PathBuilder::stroke(px(1.));
    trace(&outline.line, &mut line, bounds.origin, mirror);
    if let Ok(path) = line.build() {
        window.paint_path(path, edge);
    }
}

/// The surface of a carved label around its button: the two halves, the lower one the upper
/// turned over about the item's middle.
fn paint_carve(
    above: RailCarveEnd,
    below: RailCarveEnd,
    bounds: Bounds<Pixels>,
    on_right: bool,
    fill: Hsla,
    edge: Hsla,
    window: &mut Window,
) {
    let width = unzoom(bounds.size.width);
    let mirror = on_right.then_some(width);
    let upper = carve_half(above, width);
    let lower = carve_half(below, width).flipped(RAIL_ITEM_SIZE / 2.);
    paint_outline(&upper, bounds, mirror, fill, edge, window);
    paint_outline(&lower, bounds, mirror, fill, edge, window);
}

/// The card of the sidebar's panel over what it holds: the canvas outside its rounded
/// corners, then its hairline (`border` and `borderRadius` of the card in `Sidebar.tsx`,
/// which cut its content off there).
pub(crate) fn paint_card(
    bounds: Bounds<Pixels>,
    radii: [f32; 4],
    canvas_color: Hsla,
    edge: Hsla,
    window: &mut Window,
) {
    use muxus_app::state::rail_outline::{card_corners, card_edge};
    let (width, height) = (unzoom(bounds.size.width), unzoom(bounds.size.height));
    for corner in card_corners(width, height, radii) {
        let mut shape = PathBuilder::fill();
        trace(&corner, &mut shape, bounds.origin, None);
        shape.close();
        if let Ok(path) = shape.build() {
            window.paint_path(path, canvas_color);
        }
    }
    let mut line = PathBuilder::stroke(px(1.));
    trace(
        &card_edge(width, height, radii),
        &mut line,
        bounds.origin,
        None,
    );
    line.close();
    if let Ok(path) = line.build() {
        window.paint_path(path, edge);
    }
}
