//! What the sidebar's rail holds and how it answers, without a window: the parts of
//! `client/src/layout/Sidebar.tsx` and `layout/AppShell.tsx` that are rules rather than
//! drawing, and `client/src/panel-names.ts`.

use muxus_store::prefs::layout::MIN_ENVIRONMENTS_PANEL_WIDTH;

use super::canvas_drop::RailDrag;
use super::flow_geometry::rail_items_over;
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
pub enum RailButton {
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
    Button(RailButton),
}

/// `RAIL_SPARE_ITEMS`: what the rail leaves out in a window too short for all of it, the
/// first one first. All but the pin are in the launcher or the settings as well.
pub const RAIL_SPARE_ITEMS: [RailButton; 5] = [
    RailButton::Pin,
    RailButton::Shortcuts,
    RailButton::Appearance,
    RailButton::History,
    RailButton::Monitor,
];

/// `useRailItemsLeftOut`: the spare items a rail `height` px tall with `views` views leaves
/// out. The settings are the one item beside the views that always stays.
pub fn rail_items_left_out(height: f32, views: usize) -> &'static [RailButton] {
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
    left_out: &[RailButton],
) -> (Vec<RailEntry>, Vec<RailEntry>) {
    let connected_index = connected.and_then(|view| views.iter().position(|v| *v == view));
    // A label carved beside the joined item ends flat on its edge instead of cutting into it.
    let carve_end = |neighbor: Option<usize>| match neighbor {
        Some(index) if Some(index) == connected_index => RailCarveEnd::Flat,
        _ => RailCarveEnd::Shoulder,
    };
    let shown = |button: RailButton| !left_out.contains(&button);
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
    if shown(RailButton::Monitor) {
        upper.push(RailEntry {
            id: RailItemId::Button(RailButton::Monitor),
            above: carve_end(views.len().checked_sub(1)),
            below: RailCarveEnd::Shoulder,
        });
    }
    let mut lower = Vec::new();
    for button in [
        RailButton::History,
        RailButton::Appearance,
        RailButton::Shortcuts,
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
        id: RailItemId::Button(RailButton::Settings),
        above: RailCarveEnd::Shoulder,
        // The last one without the pin below it.
        below: if shown(RailButton::Pin) {
            RailCarveEnd::Shoulder
        } else {
            RailCarveEnd::Open
        },
    });
    if shown(RailButton::Pin) {
        lower.push(RailEntry {
            id: RailItemId::Button(RailButton::Pin),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::flow_geometry::rail_height;

    fn ids(entries: &[RailEntry]) -> Vec<RailItemId> {
        entries.iter().map(|entry| entry.id).collect()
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
            [RailButton::Pin]
        );
        assert_eq!(
            rail_items_left_out(rail_height(8), views),
            [
                RailButton::Pin,
                RailButton::Shortcuts,
                RailButton::Appearance
            ]
        );
        // However short, the views and the settings stay.
        assert_eq!(rail_items_left_out(10., views), RAIL_SPARE_ITEMS);
        let (upper, lower) = rail_entries(&view_order(true), None, &RAIL_SPARE_ITEMS);
        assert_eq!(upper.len(), 5);
        assert_eq!(ids(&lower), [RailItemId::Button(RailButton::Settings)]);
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
                RailItemId::Button(RailButton::Monitor),
            ]
        );
        assert_eq!(
            ids(&lower),
            [
                RailItemId::Button(RailButton::History),
                RailItemId::Button(RailButton::Appearance),
                RailItemId::Button(RailButton::Shortcuts),
                RailItemId::Button(RailButton::Settings),
                RailItemId::Button(RailButton::Pin),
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
}
