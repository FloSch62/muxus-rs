//! What the sidebar's rail holds and how it answers, without a window: the parts of
//! `client/src/layout/Sidebar.tsx` and `layout/AppShell.tsx` that are rules rather than
//! drawing, and `client/src/panel-names.ts`.

use muxus_store::prefs::layout::MIN_ENVIRONMENTS_PANEL_WIDTH;

use super::canvas_drop::RailDrag;
use super::flow_geometry::{RAIL_ITEM_SIZE, rail_items_over};
use super::ui::SidebarView;
use crate::features::forwarding::model::ForwardsSummary;

/// What the sidebar's panels are called (`panel-names.ts`). The rail, the menus that lead to
/// a panel and the settings that are about one all say the same name, from here.
///
/// The saved hosts, with their sessions beneath them: the panel and the tab.
pub const HOSTS_PANEL_LABEL: &str = "Hosts";
/// What hosts run: containers, clusters, labs, virtual machines, Rex servers and listening ports.
pub const ENVIRONMENTS_PANEL_LABEL: &str = "Workloads";
/// The Git repository of the folder the active session is in.
pub const SOURCE_CONTROL_PANEL_LABEL: &str = "Source control";

/// The rail's views, top to bottom (`ALL_VIEWS`). The connector finds its item by this order.
pub const ALL_VIEWS: [SidebarView; 5] = [
    SidebarView::Hosts,
    SidebarView::Files,
    SidebarView::SourceControl,
    SidebarView::Environments,
    SidebarView::Forwarding,
];

/// `useViewOrder`: the views on the rail, source control only while it is turned on.
pub fn view_order(source_control: bool) -> Vec<SidebarView> {
    ALL_VIEWS
        .into_iter()
        .filter(|view| source_control || *view != SidebarView::SourceControl)
        .collect()
}

/// The view the panel shows: a view taken off the rail leaves the hosts in its place.
pub fn shown_view(order: &[SidebarView], view: SidebarView) -> SidebarView {
    if order.contains(&view) {
        view
    } else {
        SidebarView::Hosts
    }
}

/// `VIEW_META`: a view's name, its icon, and what opens when the icon is dropped on a pane
/// or the tab strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewMeta {
    pub label: &'static str,
    pub icon: &'static str,
    pub drag: RailDrag,
}

pub fn view_meta(view: SidebarView) -> ViewMeta {
    match view {
        SidebarView::Hosts => ViewMeta {
            label: HOSTS_PANEL_LABEL,
            icon: "DnsOutlined",
            drag: RailDrag::Pane,
        },
        SidebarView::Files => ViewMeta {
            label: "File browser",
            icon: "FolderOutlined",
            drag: RailDrag::Files,
        },
        SidebarView::SourceControl => ViewMeta {
            label: SOURCE_CONTROL_PANEL_LABEL,
            icon: "SourceControl",
            drag: RailDrag::Git,
        },
        SidebarView::Environments => ViewMeta {
            label: ENVIRONMENTS_PANEL_LABEL,
            icon: "ViewInArOutlined",
            drag: RailDrag::Workloads,
        },
        SidebarView::Forwarding => ViewMeta {
            label: "Port forwarding",
            icon: "SwapHorizOutlined",
            drag: RailDrag::Ports,
        },
    }
}

/// The rail's buttons that are no views: the host monitor under the views, and the group at
/// the rail's lower end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailAction {
    Monitor,
    History,
    Appearance,
    Shortcuts,
    Settings,
    Pin,
}

/// One item of the rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RailItemId {
    View(SidebarView),
    Button(RailAction),
}

/// `RAIL_SPARE_ITEMS`: what the rail leaves out in a window too short for all of it, the
/// first one first. All but the pin are in the launcher or the settings as well.
pub const RAIL_SPARE_ITEMS: [RailAction; 5] = [
    RailAction::Pin,
    RailAction::Shortcuts,
    RailAction::Appearance,
    RailAction::History,
    RailAction::Monitor,
];

/// `useRailItemsLeftOut`: the spare items a rail `height` px tall with `views` views leaves
/// out. The settings are the one item beside the views that always stays.
pub fn rail_items_left_out(height: f32, views: usize) -> &'static [RailAction] {
    let over = rail_items_over(height, views + 1 + RAIL_SPARE_ITEMS.len());
    &RAIL_SPARE_ITEMS[..over.min(RAIL_SPARE_ITEMS.len())]
}

/// How the carved label of an item ends toward the item above or below it (`RailCarveEnd`).
/// - `Shoulder`: the rail's edge runs on past the item, and bends out around the label.
/// - `Flat`: the item on that side is joined to the panel. Its edge is the label's edge too:
///   one line, and the join stays whole.
/// - `Open`: the item stands at the end of the sheet beside the rail. There is no edge beyond
///   it to bend, so the sheet's corner steps aside instead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RailCarveEnd {
    #[default]
    Shoulder,
    Flat,
    Open,
}

/// An item of the rail as it is drawn: which one, and how its carved label ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RailEntry {
    pub id: RailItemId,
    pub above: RailCarveEnd,
    pub below: RailCarveEnd,
}

/// The rail's items in its two groups: the views with the host monitor under them, and the
/// buttons at its lower end (`SidebarRail`). `connected` is the view the open panel shows,
/// `left_out` what a short window has no room for.
pub fn rail_entries(
    views: &[SidebarView],
    connected: Option<SidebarView>,
    left_out: &[RailAction],
) -> (Vec<RailEntry>, Vec<RailEntry>) {
    let connected_index = connected.and_then(|view| views.iter().position(|v| *v == view));
    // A label carved beside the joined item ends flat on its edge instead of cutting into it.
    let carve_end = |neighbor: Option<usize>| match neighbor {
        Some(index) if Some(index) == connected_index => RailCarveEnd::Flat,
        _ => RailCarveEnd::Shoulder,
    };
    let shown = |button: RailAction| !left_out.contains(&button);
    let mut upper: Vec<RailEntry> = views
        .iter()
        .enumerate()
        .map(|(index, view)| RailEntry {
            id: RailItemId::View(*view),
            // The first item stands at the top of the sheet beside the rail.
            above: if index == 0 {
                RailCarveEnd::Open
            } else {
                carve_end(Some(index - 1))
            },
            below: carve_end(Some(index + 1)),
        })
        .collect();
    if shown(RailAction::Monitor) {
        upper.push(RailEntry {
            id: RailItemId::Button(RailAction::Monitor),
            above: carve_end(views.len().checked_sub(1)),
            below: RailCarveEnd::Shoulder,
        });
    }
    let mut lower = Vec::new();
    for button in [
        RailAction::History,
        RailAction::Appearance,
        RailAction::Shortcuts,
    ] {
        if shown(button) {
            lower.push(RailEntry {
                id: RailItemId::Button(button),
                above: RailCarveEnd::Shoulder,
                below: RailCarveEnd::Shoulder,
            });
        }
    }
    lower.push(RailEntry {
        id: RailItemId::Button(RailAction::Settings),
        above: RailCarveEnd::Shoulder,
        // The last one without the pin below it.
        below: if shown(RailAction::Pin) {
            RailCarveEnd::Shoulder
        } else {
            RailCarveEnd::Open
        },
    });
    if shown(RailAction::Pin) {
        lower.push(RailEntry {
            id: RailItemId::Button(RailAction::Pin),
            above: RailCarveEnd::Shoulder,
            // The last item stands at the bottom of the sheet beside the rail.
            below: RailCarveEnd::Open,
        });
    }
    (upper, lower)
}

/// `onTabKeyDown`: the view an arrow, Home or End key on the view `current` goes to. Arrow
/// keys move between the views and bring the one they land on to the front.
pub fn rail_key_target(
    views: &[SidebarView],
    current: SidebarView,
    key: &str,
) -> Option<SidebarView> {
    if views.is_empty() {
        return None;
    }
    let count = views.len();
    // A view that is not on the rail counts from before the first, as `indexOf` gives -1.
    let index = views.iter().position(|view| *view == current);
    let target = match key {
        "down" => index.map_or(0, |index| (index + 1) % count),
        "up" => match index {
            Some(index) => (index + count - 1) % count,
            None => (count * 2 - 2) % count,
        },
        "home" => 0,
        "end" => count - 1,
        _ => return None,
    };
    Some(views[target])
}

/// The view that takes the Tab key among the rail's views (the roving tab stop): the one
/// joined to the open panel, else the first.
pub fn roving_view(views: &[SidebarView], connected: Option<SidebarView>) -> Option<SidebarView> {
    connected
        .filter(|view| views.contains(view))
        .or_else(|| views.first().copied())
}

/// `forwardingLabel`: the forwarding item's name with what its forwards are doing.
pub fn forwarding_label(forwards: &ForwardsSummary) -> String {
    let summary: Vec<String> = [
        (forwards.active, "active"),
        (forwards.starting, "starting"),
        (forwards.interrupted, "interrupted"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    if summary.is_empty() {
        "Port forwarding".into()
    } else {
        format!("Port forwarding · {}", summary.join(", "))
    }
}

/// The source control item's name with the changed files it counts.
pub fn source_control_label(changes: usize) -> String {
    if changes == 0 {
        return SOURCE_CONTROL_PANEL_LABEL.into();
    }
    let files = if changes == 1 { "file" } else { "files" };
    format!("{SOURCE_CONTROL_PANEL_LABEL} · {changes} changed {files}")
}

/// `RailBadge`: what a count on an icon's corner says; nothing for none.
pub fn badge_text(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=99 => Some(count.to_string()),
        _ => Some("99+".into()),
    }
}

/// The appearance item's name: the theme in use, or that the system chooses.
pub fn appearance_label(theme: Option<&str>) -> String {
    format!("Appearance: {}", theme.unwrap_or("System"))
}

/// The pin's name says what a click does.
pub fn pin_label(pinned: bool) -> &'static str {
    if pinned { "Unpin labels" } else { "Pin labels" }
}

/// The room around the pane canvas (`AppShell.tsx`): the gap of a sheet on every side but the
/// sidebar's, which brings the gap on its own side, and none at all in focus mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasGaps {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    /// With the sidebar's panel closed the panes stand where its card would: a pixel into the
    /// rail, so a label carved out of the rail meets their edge. A margin toward the sidebar.
    pub beside_rail: f32,
}

pub fn canvas_gaps(
    focus_mode: bool,
    show_sidebar: bool,
    sidebar_on_right: bool,
    panel_open: bool,
) -> CanvasGaps {
    let gap = muxus_ui::theme::sheet::GAP;
    let level = if focus_mode { 0. } else { gap };
    CanvasGaps {
        top: level,
        bottom: level,
        left: if focus_mode || (show_sidebar && !sidebar_on_right) {
            0.
        } else {
            gap
        },
        right: if focus_mode || (show_sidebar && sidebar_on_right) {
            0.
        } else {
            gap
        },
        beside_rail: if show_sidebar && !panel_open { -1. } else { 0. },
    }
}

/// Room the Workloads panel leaves for a usable workspace (`calc(100% - 560px)`).
const ENVIRONMENTS_RESERVED_WIDTH: f64 = 560.;

/// How wide the panel's frame is in a row `row_width` px wide: the stored width of the view
/// (all panels but Workloads share one, so switching between them never reflows the
/// terminals), within what the frame's CSS allows (`maxWidth: 45%`; Workloads at least its
/// minimum and at most `100% - 560px`).
pub fn frame_width(
    view: SidebarView,
    sidebar_width: f64,
    environments_width: f64,
    row_width: f64,
) -> f64 {
    if view == SidebarView::Environments {
        environments_width
            .min(row_width - ENVIRONMENTS_RESERVED_WIDTH)
            .max(MIN_ENVIRONMENTS_PANEL_WIDTH)
    } else {
        sidebar_width.min(row_width * 0.45)
    }
}

/// The widest an item gets with its label (`--rail-item-max-width` of `RailItem.tsx`).
pub const RAIL_ITEM_MAX_WIDTH: f32 = 260.;
/// How far from its place a carved label starts on its way in (`--rail-label-offset`).
pub const RAIL_LABEL_OFFSET: f32 = -4.;
/// How long the connector takes from one item to the next (`transform 260ms` of `Connector`).
pub const CONNECTOR_SLIDE_MS: f32 = 260.;
/// How long a view takes to settle in when it comes to the front (`muxus-sidebar-view`).
pub const VIEW_SETTLE_MS: f32 = 180.;
/// `transition: border-radius 200ms` of the card: its corner beside the rail's first item
/// straightens as the item joins it and rounds again as another does.
pub const CARD_CORNER_MS: f32 = 200.;
/// How far to the left of its place a view starts (`translateX(-6px)`).
pub const VIEW_SETTLE_OFFSET: f32 = -6.;
/// How long a panel that fills the window takes to grow out of the sidebar it was
/// (`animation: muxus-panel-fill-… 200ms cubic-bezier(0.2, 0, 0, 1)` of `Sidebar.tsx`).
pub const PANEL_FILL_MS: f32 = 200.;

/// The height of `cubic-bezier(x1, y1, x2, y2)` where it is `x` of the way along.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        3. * (1. - t) * (1. - t) * t * a + 3. * (1. - t) * t * t * b + t * t * t
    };
    let x = x.clamp(0., 1.);
    let (mut low, mut high) = (0_f32, 1_f32);
    for _ in 0..24 {
        let middle = (low + high) / 2.;
        if at(x1, x2, middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    at(y1, y2, (low + high) / 2.)
}

/// The curve of the rail's motion (`RAIL_MOTION`) and of the connector's slide:
/// `cubic-bezier(0.4, 0, 0.2, 1)`.
pub fn rail_ease(progress: f32) -> f32 {
    cubic_bezier(0.4, 0., 0.2, 1., progress)
}

/// The curve a view settles in on: `cubic-bezier(0.2, 0, 0, 1)`.
pub fn view_ease(progress: f32) -> f32 {
    cubic_bezier(0.2, 0., 0., 1., progress)
}

/// How long a move of the rail or of its panel takes: no time where less motion is asked for
/// (`'@media (prefers-reduced-motion: reduce)': { transition: 'none' }` of `RailItem.tsx`,
/// and of the connector and the view that settles in `Sidebar.tsx`).
pub fn rail_motion_ms(duration_ms: f32, reduce_motion: bool) -> f32 {
    if reduce_motion { 0. } else { duration_ms }
}

/// Where a value is on its way from `from` to `to`, `elapsed_ms` into a transition of
/// `duration_ms`, and whether it is still on its way.
pub fn transition(
    from: f32,
    to: f32,
    elapsed_ms: f32,
    duration_ms: f32,
    ease: fn(f32) -> f32,
) -> (f32, bool) {
    if from == to || elapsed_ms >= duration_ms {
        return (to, false);
    }
    let progress = (elapsed_ms / duration_ms).max(0.);
    (from + (to - from) * ease(progress), true)
}

/// How far a panel that fills the window has grown out of the sidebar it was, `elapsed_ms`
/// after it began to: 0 is the sidebar's width, 1 the whole of the room beside the rail; and
/// whether it still grows (`muxus-panel-fill`: the panel is laid out as wide as it ends up
/// and cut to the sidebar's width at first). It fills at once where less motion is asked
/// for (`animation: none`). Only the panel that fills has the animation: on its way back it
/// is the sidebar again from one frame to the next.
pub fn panel_fill_share(elapsed_ms: f32, reduce_motion: bool) -> (f32, bool) {
    let lasts = rail_motion_ms(PANEL_FILL_MS, reduce_motion);
    transition(0., 1., elapsed_ms, lasts, view_ease)
}

/// How wide an unpinned item is while its label is on its way out of the rail or back:
/// the item's `max-width` runs between the icon's square and its widest, and the item is
/// as wide as its content up to that.
pub fn revealed_width(content: f32, reveal: f32) -> f32 {
    let limit = RAIL_ITEM_SIZE + (RAIL_ITEM_MAX_WIDTH - RAIL_ITEM_SIZE) * reveal.clamp(0., 1.);
    content.clamp(RAIL_ITEM_SIZE, limit.max(RAIL_ITEM_SIZE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::flow_geometry::rail_height;

    fn ids(entries: &[RailEntry]) -> Vec<RailItemId> {
        entries.iter().map(|entry| entry.id).collect()
    }

    /// `prefers-reduced-motion`: a label is out of the rail, the connector at its item and a
    /// view in its place at once; the rail takes its time otherwise.
    #[test]
    fn the_rail_does_not_move_where_less_motion_is_asked_for() {
        let label = crate::state::flow_geometry::RAIL_MOTION_MS as f32;
        for lasts in [label, CONNECTOR_SLIDE_MS, VIEW_SETTLE_MS] {
            assert_eq!(rail_motion_ms(lasts, false), lasts);
            let (at, moving) = transition(0., 1., 1., rail_motion_ms(lasts, false), rail_ease);
            assert!(moving && at > 0. && at < 1.);
            assert_eq!(
                transition(0., 1., 0., rail_motion_ms(lasts, true), rail_ease),
                (1., false)
            );
        }
    }

    /// `muxus-panel-fill`: 200 ms along `cubic-bezier(0.2, 0, 0, 1)`, which is fast at
    /// first, and no time at all where less motion is asked for.
    #[test]
    fn a_panel_that_fills_the_window_grows_for_200_ms() {
        let (first, growing) = panel_fill_share(0., false);
        assert!(growing && first.abs() < 1e-6, "{first}");
        let (early, growing) = panel_fill_share(50., false);
        assert!(growing && early > 0.5 && early < 1., "{early}");
        let (late, growing) = panel_fill_share(150., false);
        assert!(growing && late > early && late < 1., "{late}");
        assert_eq!(panel_fill_share(200., false), (1., false));
        assert_eq!(panel_fill_share(900., false), (1., false));
        assert_eq!(panel_fill_share(0., true), (1., false));
    }

    #[test]
    fn source_control_has_its_place_on_the_rail_only_while_it_is_turned_on() {
        assert_eq!(view_order(true), ALL_VIEWS);
        assert_eq!(
            view_order(false),
            [
                SidebarView::Hosts,
                SidebarView::Files,
                SidebarView::Environments,
                SidebarView::Forwarding
            ]
        );
        // A view taken off the rail leaves the hosts in its place.
        let without = view_order(false);
        assert_eq!(
            shown_view(&without, SidebarView::SourceControl),
            SidebarView::Hosts
        );
        assert_eq!(shown_view(&without, SidebarView::Files), SidebarView::Files);
    }

    #[test]
    fn the_views_are_named_and_dragged_as_the_client_does() {
        let names: Vec<(&str, RailDrag)> = ALL_VIEWS
            .iter()
            .map(|view| (view_meta(*view).label, view_meta(*view).drag))
            .collect();
        assert_eq!(
            names,
            [
                ("Hosts", RailDrag::Pane),
                ("File browser", RailDrag::Files),
                ("Source control", RailDrag::Git),
                ("Workloads", RailDrag::Workloads),
                ("Port forwarding", RailDrag::Ports),
            ]
        );
    }

    #[test]
    fn a_short_rail_leaves_out_the_pin_first_and_never_the_settings() {
        let views = 5;
        assert!(rail_items_left_out(f32::INFINITY, views).is_empty());
        assert!(rail_items_left_out(rail_height(11), views).is_empty());
        assert_eq!(
            rail_items_left_out(rail_height(11) - 1., views),
            [RailAction::Pin]
        );
        assert_eq!(
            rail_items_left_out(rail_height(8), views),
            [
                RailAction::Pin,
                RailAction::Shortcuts,
                RailAction::Appearance
            ]
        );
        // However short, the views and the settings stay.
        assert_eq!(rail_items_left_out(10., views), RAIL_SPARE_ITEMS);
        let (upper, lower) = rail_entries(&view_order(true), None, &RAIL_SPARE_ITEMS);
        assert_eq!(upper.len(), 5);
        assert_eq!(ids(&lower), [RailItemId::Button(RailAction::Settings)]);
        // The last one without the pin below it stands at the end of the sheet.
        assert_eq!(lower[0].below, RailCarveEnd::Open);
    }

    #[test]
    fn the_rail_holds_the_views_the_monitor_and_the_buttons_at_its_lower_end() {
        let views = view_order(true);
        let (upper, lower) = rail_entries(&views, Some(SidebarView::Files), &[]);
        assert_eq!(
            ids(&upper),
            [
                RailItemId::View(SidebarView::Hosts),
                RailItemId::View(SidebarView::Files),
                RailItemId::View(SidebarView::SourceControl),
                RailItemId::View(SidebarView::Environments),
                RailItemId::View(SidebarView::Forwarding),
                RailItemId::Button(RailAction::Monitor),
            ]
        );
        assert_eq!(
            ids(&lower),
            [
                RailItemId::Button(RailAction::History),
                RailItemId::Button(RailAction::Appearance),
                RailItemId::Button(RailAction::Shortcuts),
                RailItemId::Button(RailAction::Settings),
                RailItemId::Button(RailAction::Pin),
            ]
        );
        // The neighbors of the joined item carve their labels flat toward it.
        assert_eq!(
            (upper[0].above, upper[0].below),
            (RailCarveEnd::Open, RailCarveEnd::Flat)
        );
        assert_eq!(
            (upper[2].above, upper[2].below),
            (RailCarveEnd::Flat, RailCarveEnd::Shoulder)
        );
        assert_eq!(upper[5].above, RailCarveEnd::Shoulder);
        assert_eq!(
            (lower[3].below, lower[4].below),
            (RailCarveEnd::Shoulder, RailCarveEnd::Open)
        );
        // The monitor stands under the last view.
        let (upper, _) = rail_entries(&views, Some(SidebarView::Forwarding), &[]);
        assert_eq!(upper[5].above, RailCarveEnd::Flat);
        // With the panel closed nothing is joined.
        let (upper, _) = rail_entries(&views, None, &[]);
        assert!(
            upper[1..]
                .iter()
                .all(|entry| entry.above == RailCarveEnd::Shoulder)
        );
    }

    #[test]
    fn arrow_keys_walk_the_views_and_wrap() {
        let views = view_order(true);
        let key = |current, key| rail_key_target(&views, current, key);
        assert_eq!(key(SidebarView::Hosts, "down"), Some(SidebarView::Files));
        assert_eq!(
            key(SidebarView::Forwarding, "down"),
            Some(SidebarView::Hosts)
        );
        assert_eq!(key(SidebarView::Hosts, "up"), Some(SidebarView::Forwarding));
        assert_eq!(
            key(SidebarView::Environments, "up"),
            Some(SidebarView::SourceControl)
        );
        assert_eq!(
            key(SidebarView::Environments, "home"),
            Some(SidebarView::Hosts)
        );
        assert_eq!(
            key(SidebarView::Files, "end"),
            Some(SidebarView::Forwarding)
        );
        assert_eq!(key(SidebarView::Files, "left"), None);
        // Without source control the walk skips it.
        let views = view_order(false);
        assert_eq!(
            rail_key_target(&views, SidebarView::Files, "down"),
            Some(SidebarView::Environments)
        );
        // The tab stop is the joined view, else the first.
        assert_eq!(
            roving_view(&views, Some(SidebarView::Forwarding)),
            Some(SidebarView::Forwarding)
        );
        assert_eq!(roving_view(&views, None), Some(SidebarView::Hosts));
    }

    #[test]
    fn the_forwarding_item_says_what_its_forwards_are_doing() {
        let none = ForwardsSummary::default();
        assert_eq!(forwarding_label(&none), "Port forwarding");
        let active = ForwardsSummary {
            total: 1,
            active: 1,
            ..none
        };
        assert_eq!(forwarding_label(&active), "Port forwarding · 1 active");
        let mixed = ForwardsSummary {
            total: 6,
            active: 2,
            starting: 1,
            interrupted: 3,
        };
        assert_eq!(
            forwarding_label(&mixed),
            "Port forwarding · 2 active, 1 starting, 3 interrupted"
        );
        assert_eq!(badge_text(0), None);
        assert_eq!(badge_text(7).as_deref(), Some("7"));
        assert_eq!(badge_text(99).as_deref(), Some("99"));
        assert_eq!(badge_text(100).as_deref(), Some("99+"));
    }

    #[test]
    fn the_other_items_names() {
        assert_eq!(source_control_label(0), "Source control");
        assert_eq!(source_control_label(1), "Source control · 1 changed file");
        assert_eq!(source_control_label(4), "Source control · 4 changed files");
        assert_eq!(appearance_label(None), "Appearance: System");
        assert_eq!(appearance_label(Some("Fjord")), "Appearance: Fjord");
        assert_eq!(pin_label(false), "Pin labels");
        assert_eq!(pin_label(true), "Unpin labels");
    }

    #[test]
    fn the_sidebar_brings_the_gap_on_its_own_side() {
        // Sidebar on the left, its panel open: no gap toward it.
        let gaps = canvas_gaps(false, true, false, true);
        assert_eq!(
            (
                gaps.top,
                gaps.bottom,
                gaps.left,
                gaps.right,
                gaps.beside_rail
            ),
            (6., 6., 0., 6., 0.)
        );
        // On the right.
        let gaps = canvas_gaps(false, true, true, true);
        assert_eq!((gaps.left, gaps.right), (6., 0.));
        // The panel closed: a pixel into the rail.
        assert_eq!(canvas_gaps(false, true, false, false).beside_rail, -1.);
        // The sidebar hidden: the panes keep the gap on every side.
        let gaps = canvas_gaps(false, false, false, false);
        assert_eq!(
            (
                gaps.top,
                gaps.bottom,
                gaps.left,
                gaps.right,
                gaps.beside_rail
            ),
            (6., 6., 6., 6., 0.)
        );
        // Focus mode: none at all.
        let gaps = canvas_gaps(true, false, false, true);
        assert_eq!(
            (
                gaps.top,
                gaps.bottom,
                gaps.left,
                gaps.right,
                gaps.beside_rail
            ),
            (0., 0., 0., 0., 0.)
        );
    }

    #[test]
    fn the_frame_is_as_wide_as_the_view_asks_within_what_the_window_leaves() {
        let width = |view, row| frame_width(view, 288., 460., row);
        assert_eq!(width(SidebarView::Hosts, 1420.), 288.);
        assert_eq!(width(SidebarView::Forwarding, 1420.), 288.);
        assert_eq!(width(SidebarView::Environments, 1420.), 460.);
        // `maxWidth: 45%` of the row.
        assert_eq!(width(SidebarView::Files, 600.), 270.);
        // Workloads leaves 560px to the panes, and never goes below its least width.
        assert_eq!(width(SidebarView::Environments, 1000.), 440.);
        assert_eq!(width(SidebarView::Environments, 800.), 340.);
    }

    #[test]
    fn the_curves_start_and_end_where_css_puts_them() {
        for ease in [rail_ease, view_ease] {
            assert!(ease(0.).abs() < 1e-4);
            assert!((ease(1.) - 1.).abs() < 1e-4);
            // Never backwards.
            let mut last = 0.;
            for step in 1..=20 {
                let now = ease(step as f32 / 20.);
                assert!(now >= last);
                last = now;
            }
        }
        // cubic-bezier(0.4, 0, 0.2, 1) is past halfway at half time, and the curve a view
        // settles in on is well ahead of it.
        assert!((rail_ease(0.5) - 0.7756).abs() < 0.002);
        assert!((view_ease(0.5) - 0.878).abs() < 0.003);
    }

    #[test]
    fn a_transition_runs_from_where_the_value_was_to_where_it_belongs() {
        let linear: fn(f32) -> f32 = |progress| progress;
        assert_eq!(transition(0., 42., 0., 260., linear), (0., true));
        assert_eq!(transition(0., 42., 130., 260., linear), (21., true));
        assert_eq!(transition(0., 42., 260., 260., linear), (42., false));
        assert_eq!(transition(0., 42., 900., 260., linear), (42., false));
        // Nowhere to go: at rest.
        assert_eq!(transition(84., 84., 10., 260., linear), (84., false));
    }

    #[test]
    fn a_label_comes_out_as_far_as_the_items_widest_lets_it() {
        // At rest the item is the icon's square; fully out it is as wide as its content.
        assert_eq!(revealed_width(125., 0.), RAIL_ITEM_SIZE);
        assert_eq!(revealed_width(125., 1.), 125.);
        // The limit runs from 36 to 260, so a short label is out before the motion ends.
        assert_eq!(revealed_width(125., 0.25), 92.);
        assert_eq!(revealed_width(125., 0.5), 125.);
        // Nothing is wider than the widest.
        assert_eq!(revealed_width(400., 1.), RAIL_ITEM_MAX_WIDTH);
    }
}
