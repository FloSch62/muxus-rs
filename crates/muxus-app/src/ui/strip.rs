//! The rows of tabs (`components/TabStrip.tsx`): one for each tab view with the one shared
//! strip, one for each pane without it, from the same code. The groups of the shared strip and
//! the buttons at its end are in `ui::group_controls`, the buttons of a pane's own row and the
//! lists a row opens in `ui::strip_actions`, drags, slides and the scroll that keeps the active
//! tab in view in `ui::tab_drag`. What a row shows and how wide its parts are is decided in
//! `muxus_app::state::tab_strip`.

use std::collections::HashMap;
use std::sync::Arc;

use indexmap::IndexMap;
use muxus_app::features::notices::tab_strip::{
    TAB_SCROLL_TOLERANCE, TabScrollState, earlier_tabs_button, later_tabs_button, scroll_row_by,
    scroll_step, wheel_delta,
};
use muxus_app::features::wsl::{local_shell_picture, picture_icon};
use muxus_app::model::SessionProfile;
use muxus_app::state::pane_actions::named_by_host;
use muxus_app::state::tab_groups::{
    TabGroup, TabLabel, groups_in_strip, tab_labels, tabs_in_strip,
};
use muxus_app::state::tab_strip::{
    RowItem, RowLayout, StripMode, TAB_MARGIN, TabGlyph, Trouble, color_in_group, compact_actions,
    flat_tab_width, group_inset, grouped_tab_width, independent_tab_width, reveal_room, strip_mode,
    strip_title, tab_hint, tab_room, tab_status_label, trouble,
};
use muxus_app::state::tab_views::view_labels;
use muxus_app::state::tabs::{Edge, TabStatus, TerminalTab, tabs_in_order};
use muxus_app::state::workspace_layout::{PaneDirection, PaneNode, flatten_pane_layout};
use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    Animation, AnimationExt, AnyElement, AnyView, App, AppContext, BoxShadow, ClickEvent, Context,
    CursorStyle, Div, ElementId, Hsla, Image, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, img, point, px,
};
use muxus_ui::host_icon::{host_icon, host_icon_asset};
use muxus_ui::host_name::host_name;
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::text::TextStyleExt;
use muxus_ui::theme::tab_style::{
    TabStripMode, flat_rest_surface, insertion_line, tab_surface, tile_outline,
};
use muxus_ui::theme::{ActiveTheme, Status, Theme, layout};
use muxus_ui::widgets::display::vertical_divider;
use muxus_ui::widgets::tooltip::{Placement as TipPlacement, bounds_probe};
use muxus_ui::widgets::{AnchorBounds, CircularProgress, IconButton, Tooltip};

use crate::ui::canvas::PaneGeometry;
use crate::ui::group_controls::GroupLook;
use crate::ui::paste_progress::tab_paste_progress;
use crate::ui::prefs::TabNumberVisibility;
use crate::ui::shell::{AppShell, ShellMenu};
use crate::ui::tab_drag::viewport_width;

/// A tab being dragged within or between rows of tabs.
#[derive(Clone, Debug)]
pub struct DraggedTab {
    pub tab_id: String,
    pub title: SharedString,
    pub icon: &'static str,
}

/// The drag image: the tab as it looks in the strip.
pub struct DraggedTabView(pub(crate) DraggedTab);

impl Render for DraggedTabView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(SHARED_TAB_HEIGHT))
            .w(px(muxus_app::state::tab_strip::FLAT_TAB_WIDTH))
            .px(px(10.))
            .rounded(px(muxus_ui::theme::tab_style::COMPACT_TAB_RADIUS))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.divider)
            .opacity(0.9)
            .child(icon(self.0.icon, 16., p.text.secondary))
            .child(
                div()
                    .ui_font(13., 450.)
                    .text_color(p.text.primary)
                    .child(self.0.title.clone()),
            )
    }
}

/// The drawing of a tab's icon, by its name under `assets/icons`.
pub(crate) fn glyph_asset(glyph: &TabGlyph) -> &'static str {
    match glyph {
        TabGlyph::Icon(name) => name,
        TabGlyph::Host { chosen, kind } => host_icon_asset(chosen.as_deref()).unwrap_or(kind),
        TabGlyph::Kept(_) => "Terminal",
    }
}

/// A tooltip under the middle of its control, with the arrow that points at it, as MUI
/// places one: what the control takes as its tooltip, and the probe it takes as its last
/// child to say where it is.
pub(crate) fn tip_below(
    text: impl Into<SharedString>,
) -> (
    impl Fn(&mut Window, &mut App) -> AnyView + 'static,
    AnyElement,
) {
    let anchor = AnchorBounds::default();
    (
        Tooltip::anchored(text, anchor.clone(), TipPlacement::Bottom),
        bounds_probe(&anchor).into_any_element(),
    )
}

/// A tab's icon `size` px wide. The mark of a Rex or tmux session keeps its own colors.
pub(crate) fn glyph_icon(glyph: &TabGlyph, size: f32, color: Hsla, theme: &Theme) -> AnyElement {
    match glyph {
        TabGlyph::Icon(name) => icon(name, size, color).into_any_element(),
        TabGlyph::Host { chosen, kind } => {
            host_icon(chosen.as_deref(), kind, size, color).into_any_element()
        }
        TabGlyph::Kept(server) => img(TabGlyph::logo_asset(*server, theme.palette.mode.is_dark()))
            .size(px(size))
            .flex_none()
            .into_any_element(),
    }
}

/// The menus the rows of tabs open, beside the ones of a tab, of a pane and the list of all
/// tabs (`ShellMenu::Tab`, `Pane`, `AllTabs`).
#[derive(Clone, Debug)]
pub enum StripMenu {
    /// "New": a new tab or a new tab view, from the row of `view_id`.
    New {
        view_id: Option<String>,
        position: Point<Pixels>,
    },
    /// "Pane layout": how the panes of a tab view share it.
    Layout {
        view_id: Option<String>,
        position: Point<Pixels>,
    },
    /// What the tabs of a host can do together. `row` is the row the group stands in, `front`
    /// the tab the group has in front.
    Group {
        row: String,
        view_id: Option<String>,
        front: String,
        position: Point<Pixels>,
    },
    /// "Arrange tabs" of a pane's own row: how the window's tabs share it.
    Arrange { position: Point<Pixels> },
}

impl StripMenu {
    pub fn position(&self) -> Point<Pixels> {
        match self {
            StripMenu::New { position, .. }
            | StripMenu::Layout { position, .. }
            | StripMenu::Group { position, .. }
            | StripMenu::Arrange { position, .. } => *position,
        }
    }
}

/// A group of a row as a dragged tab finds it.
pub(crate) struct GroupSpot {
    /// The group's key in the model.
    pub key: String,
    /// The tab the group has in front, which stands for it.
    pub front: String,
    /// The first and the last of its tabs, folded away or not.
    pub first: String,
    pub last: String,
    /// Where its box and its name were painted last.
    pub field: AnchorBounds,
    pub header: AnchorBounds,
}

/// What the rows of tabs keep between frames.
#[derive(Default)]
pub struct StripState {
    /// The picture of the WSL distribution each local tab runs in, by the tab, as the frame
    /// being drawn found them (`useWslDistribution` of `LocalShellIcon`).
    pictures: HashMap<String, Arc<Image>>,
    /// Which groups have their tabs folded away or out, in each row (`expansion` of each
    /// `TabStrip`): by the row, then by the group's key.
    pub expansion: HashMap<String, HashMap<String, bool>>,
    /// The tab the pointer is over, in a row or on the heading of its pane, or the front tab
    /// of the folded group whose name it is over: the tabs of its split wear the split's color
    /// (`tabLinksSx`).
    hovered: Option<String>,
    /// Each row as it was laid out last, by its tab view or pane.
    pub rows: HashMap<String, RowLayout>,
    /// The groups of each row of the shared strip, as a dragged tab finds them.
    pub(crate) spots: HashMap<String, Vec<GroupSpot>>,
    /// The titles programs set, which name a tab opened by its address (`ui::program_titles`).
    pub(crate) titles: crate::ui::program_titles::ProgramTitleState,
    /// Where each tab's title was drawn last. A tooltip is built a while after the pointer
    /// came, by the frame that was on screen then, and that frame gave the close button no
    /// room yet: the place it reads has to be the one of the frame that is on screen now.
    title_anchors: HashMap<String, AnchorBounds>,
}

impl StripState {
    /// `setExpansion`: fold the tabs of a group away, or out again.
    pub fn toggle_group(&mut self, row: &str, group: &str, expanded: bool) {
        self.expansion
            .entry(row.to_owned())
            .or_default()
            .insert(group.to_owned(), !expanded);
    }

    /// The pointer came over the tab `id`, in a row or on the heading of its pane, or over
    /// the name of the folded group it is in front of, or left it. True when that changes what
    /// is drawn.
    pub fn hover(&mut self, id: &str, over: bool) -> bool {
        let here = self.hovered.as_deref() == Some(id);
        if over == here {
            return false;
        }
        self.hovered = over.then(|| id.to_owned());
        true
    }

    /// Where the title of the tab `id` is drawn, kept from frame to frame.
    fn title_anchor(&self, id: &str) -> AnchorBounds {
        self.title_anchors.get(id).cloned().unwrap_or_default()
    }

    /// Whether the pointer is over the tab `id`.
    pub fn is_hovered(&self, id: &str) -> bool {
        self.hovered.as_deref() == Some(id)
    }

    /// `data-muxus-layout` under the pointer: the split whose tabs wear its color.
    pub fn hovered_layout(&self, labels: &IndexMap<String, TabLabel>) -> Option<usize> {
        Some(labels.get(self.hovered.as_deref()?)?.tile.as_ref()?.index)
    }
}

/// What a row is the row of, and how it is drawn this frame.
pub(crate) struct RowContext {
    /// The tab view with the one shared strip, else the pane: what the row's scroll, slides
    /// and folded groups are kept by.
    pub key: String,
    pub pane_id: String,
    pub view_id: Option<String>,
    pub mode: StripMode,
    /// The row's pane or tab view has the focus.
    pub focused: bool,
    /// Among several rows of tabs, the one whose tab view has the focus has the brighter ink.
    pub lit: bool,
    pub zoomed: bool,
    pub width: f32,
    /// The tab the row's pane shows.
    pub active_id: Option<String>,
    /// The tab the row's tab view has in focus.
    pub front_id: Option<String>,
    pub labels: IndexMap<String, TabLabel>,
    /// Groups are shown or hidden in every row at once: the switch stands at the end of the last.
    pub last_row: bool,
    pub compact: bool,
    pub overflow: bool,
    pub tab_count: usize,
    /// The tabs selected for multi-execution.
    pub multi_exec: Vec<String>,
    /// The split whose tabs wear its color, with the pointer on one of them.
    pub hovered_layout: Option<usize>,
}

/// The buttons at the end of a row, and how wide they are in all: the tabs share what is left.
pub(crate) struct ActionsRow {
    row: Div,
    width: f32,
}

impl ActionsRow {
    pub fn new(theme: &Theme) -> Self {
        let p = theme.palette;
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(ROW_HEIGHT))
            .pl(px(2.))
            .border_l_1()
            .border_color(p.divider)
            .bg(p.sidebar)
            .shadow(vec![BoxShadow {
                color: alpha(p.sidebar, 0.72),
                offset: point(px(-8.), px(0.)),
                blur_radius: px(16.),
                spread_radius: px(0.),
                inset: false,
            }]);
        // The padding and the line on its left.
        Self { row, width: 3. }
    }

    /// A button `size` px wide.
    pub fn add(mut self, button: impl IntoElement, size: f32) -> Self {
        self.row = self.row.child(button);
        self.width += size;
        self
    }

    /// `<Divider orientation="vertical" flexItem sx={{ my: 0.75, mx: 0.25 }} />`.
    pub fn divider(mut self, theme: &Theme) -> Self {
        self.row = self.row.child(vertical_divider(theme, 6., 2.));
        self.width += 5.;
        self
    }

    /// Space after the last button (`mr`).
    pub fn gap(mut self, width: f32) -> Self {
        self.row = self.row.child(div().flex_none().w(px(width)));
        self.width += width;
        self
    }

    fn finish(self) -> (Div, f32) {
        (self.row, self.width)
    }
}

/// The height of a row without the line under it (`tabStripHeight` less `pb: 1px`).
pub(crate) const ROW_HEIGHT: f32 = layout::TAB_STRIP_HEIGHT - 1.;
/// A tab of the shared strip stands 4px from the row's top and bottom.
pub(crate) const SHARED_TAB_HEIGHT: f32 = ROW_HEIGHT - 8.;
/// A small icon button with a 17px icon (`IconButton size="small"` around `fontSize: 17`).
pub(crate) const ACTION_SIZE: f32 = 27.;
/// A small icon button with the icon of its own size (`fontSize="small"`).
pub(crate) const SMALL_BUTTON: f32 = muxus_ui::icon::SMALL + 10.;

/// A split a tab is part of, as its outline needs it.
#[derive(Clone, Copy)]
struct TileLook {
    index: usize,
    visible: bool,
    joined_left: bool,
    joined_right: bool,
}

/// Something small a tab shows after its title, each of a width of its own.
enum Extra {
    Pin,
    Paste,
    Badge,
    Login,
    MultiExec(bool),
}

impl Extra {
    fn width(&self) -> f32 {
        match self {
            Extra::Pin => 13.,
            Extra::Paste => 17.,
            Extra::Badge | Extra::Login | Extra::MultiExec(_) => 14.,
        }
    }
}

/// How a tab looks in its row this frame.
pub(crate) struct TabLook {
    pub tab: TerminalTab,
    active: bool,
    pub width: f32,
    /// What it leaves free after it.
    margin: f32,
    /// How wide it is when it is as wide as what it shows (`flex: 0 0 auto`).
    natural: f32,
    number: Option<usize>,
    tile: Option<TileLook>,
    color: Option<Hsla>,
    /// The surface of the group it stands in.
    group_bg: Option<Hsla>,
    title: String,
    hint: String,
    glyph: TabGlyph,
    extras: Vec<Extra>,
    /// Under a group's name, rather than on its own in the row.
    in_group: bool,
}

/// A part of a row: a tab on its own, or the tabs of a host under its name.
enum RowPart {
    Tab(Box<TabLook>),
    Group(Box<GroupLook>, Vec<TabLook>),
}

pub(crate) fn ui_mode(mode: StripMode) -> TabStripMode {
    match mode {
        StripMode::Grouped => TabStripMode::Grouped,
        StripMode::Flat => TabStripMode::Flat,
        StripMode::Independent => TabStripMode::Independent,
    }
}

/// The surface of the copy a dragged tab leaves in its row, in pieces that do not lie over one
/// another (each is dimmed by itself): the surface `fill` inside the outline, and the outline
/// alone where the tab is `ringed`. `sides` says whether a tab of a split has a border on its
/// left and on its right (it has one above and below), `seam` that a line parts it from the
/// tab it is joined to on its right. The pieces go into the tab's box, which is the room
/// inside its borders.
fn copy_surface(
    tab_id: &str,
    fill: Option<Hsla>,
    ringed: Option<Hsla>,
    radii: [f32; 4],
    sides: Option<(bool, bool)>,
    seam: bool,
) -> (Option<Div>, Option<Div>) {
    // The borders of the tab, which lie outside what its pieces are laid out in.
    let (above, left, right) = match sides {
        Some((left, right)) => (true, left, right),
        None => (false, false, false),
    };
    let width = |on: bool| if on { 1. } else { 0. };
    let rounded = |piece: Div, [tl, tr, br, bl]: [f32; 4]| {
        piece
            .rounded_tl(px(tl))
            .rounded_tr(px(tr))
            .rounded_br(px(br))
            .rounded_bl(px(bl))
    };
    // The surface ends where a line begins: a border, the outline, or the line on the right.
    let lined = |border: bool| width(ringed.is_some() && !border);
    let inner = radii.map(|radius| {
        if above || ringed.is_some() {
            (radius - 1.).max(0.)
        } else {
            radius
        }
    });
    let fill = fill.map(|fill| {
        let (surface, outline) = (
            format!("tab-copy-surface-{tab_id}"),
            ringed.is_some() || seam,
        );
        let piece = div()
            .debug_selector(move || surface)
            .absolute()
            .top(px(lined(above)))
            .bottom(px(lined(above)))
            .left(px(lined(left)))
            .right(px(if outline {
                lined(right).max(width(seam))
            } else {
                0.
            }))
            .bg(fill);
        rounded(piece, inner)
    });
    let ring = ringed.map(|color| {
        let outline = format!("tab-copy-outline-{tab_id}");
        let piece = div()
            .debug_selector(move || outline)
            .absolute()
            .top(px(-width(above)))
            .bottom(px(-width(above)))
            .left(px(-width(left)))
            .right(px(-width(right)))
            .border_1()
            .border_color(color);
        rounded(piece, radii)
    });
    (fill, ring)
}

/// A 1px line inside the edge of a tab (`outline: 1px solid; outline-offset: -1px`).
pub(crate) fn ring(color: Hsla) -> BoxShadow {
    BoxShadow {
        color,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(1.),
        inset: true,
    }
}

impl AppShell {
    /// One row of tabs (`TabStrip`). With the one shared strip it is the row of the tab view
    /// `view_id`, and `pane_id` is the pane that view has in front; with independent strips
    /// `view_id` is `None` and the row is that of the pane. `width` is the room the row has.
    #[allow(clippy::too_many_arguments)]
    pub fn render_tab_strip(
        &mut self,
        pane_id: &str,
        view_id: Option<&str>,
        focused: bool,
        zoomed: bool,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let tabs = &self.tabs;
        self.strip
            .title_anchors
            .retain(|id, _| tabs.tab(id).is_some());
        for tab in &tabs.tabs {
            self.strip.title_anchors.entry(tab.id.clone()).or_default();
        }
        // Each tab view is a row of tabs of its own, with what it shows and the tab it has in
        // front.
        let view = view_id
            .and_then(|id| self.tabs.tab_views.iter().find(|view| view.id == id))
            .cloned();
        let groups: Option<Vec<TabGroup>> = match &view {
            Some(view) => Some(view.groups.clone()),
            None => self.tabs.groups.clone(),
        };
        let stage: Option<PaneNode> = match &view {
            Some(view) => Some(view.stage.clone()),
            None => self.tabs.stage.clone(),
        };
        let shared = groups.is_some();
        let headers = self.tabs.group_headers;
        let mode = strip_mode(shared, headers);
        let key = view_id.unwrap_or(pane_id).to_owned();
        let labels = if shared {
            view_labels(&self.tabs.tab_views, &self.tabs.tabs, headers)
        } else {
            tab_labels(
                &tabs_in_order(&self.tabs.root, &self.tabs.tabs),
                &self.tabs.layouts,
                self.tabs.stage.as_ref(),
            )
        };
        let scroll = self.tab_scroll.entry(key.clone()).or_default().clone();
        let scroll_state = TabScrollState::of(&scroll);
        // What the row lists when every tab stands on its own: every tab of its tab view, or
        // the tabs of its pane.
        let listed: Vec<TerminalTab> = match (&groups, mode) {
            (Some(groups), StripMode::Flat) => tabs_in_strip(groups, &self.tabs.tabs, false)
                .into_iter()
                .cloned()
                .collect(),
            (None, _) => self.tabs.pane_tabs(pane_id).into_iter().cloned().collect(),
            _ => Vec::new(),
        };
        let ctx = RowContext {
            key,
            pane_id: pane_id.to_owned(),
            view_id: view_id.map(str::to_owned),
            mode,
            focused,
            lit: !shared || focused,
            zoomed,
            width,
            active_id: self.active_tab_of(pane_id),
            front_id: match &view {
                Some(view) => Some(view.front.clone()),
                None => self.tabs.active_id.clone(),
            },
            last_row: view_id.is_none()
                || self.tabs.tab_views.last().map(|view| view.id.as_str()) == view_id,
            compact: compact_actions(width),
            overflow: scroll_state.overflow,
            tab_count: listed.len(),
            multi_exec: self.multi_exec.read(cx).state().selected_ids.clone(),
            // A tab in the air keeps the pointer for its split as well (`TabMotion::holds`).
            hovered_layout: self.strip.hovered_layout(&labels).or_else(|| {
                let motion = &self.tab_motion;
                let held = motion.dragging.as_deref().filter(|id| motion.holds(id))?;
                Some(labels.get(held)?.tile.as_ref()?.index)
            }),
            labels,
        };

        // The buttons first: the tabs share what they leave.
        let (actions, actions_width) = match &groups {
            Some(groups) => self
                .render_group_actions(&ctx, groups, stage.as_ref(), &theme, cx)
                .finish(),
            None => self.render_row_actions(&ctx, &theme, cx).finish(),
        };
        let available = (width - actions_width).max(0.);
        let room = tab_room(width, actions_width);

        // The front tab of the group the row's pane is in: what is kept in view while that
        // group's tabs are folded away.
        let mut current_group: Option<String> = None;
        let mut parts: Vec<RowPart> = Vec::new();
        match (&groups, mode) {
            (Some(groups), StripMode::Grouped) => {
                let expansion = self
                    .strip
                    .expansion
                    .get(&ctx.key)
                    .cloned()
                    .unwrap_or_default();
                let entries = groups_in_strip(
                    groups,
                    stage.as_ref(),
                    &self.tabs.tabs,
                    &expansion,
                    ctx.front_id.as_deref(),
                    Some(&ctx.labels),
                );
                for entry in &entries {
                    // Sessions, Host monitor and New tab stand on their own.
                    if entry.front.profile.is_none() {
                        let mut look = self.tab_look(entry.front, &ctx, None, &theme, window);
                        look.width = grouped_tab_width(look.natural, room, width);
                        look.margin = TAB_MARGIN;
                        parts.push(RowPart::Tab(Box::new(look)));
                        continue;
                    }
                    let Some(group) = self.group_look(entry, &ctx, room, &theme, window) else {
                        continue;
                    };
                    if group.current {
                        current_group = Some(group.front.id.clone());
                    }
                    let members = if entry.expanded {
                        entry
                            .members
                            .iter()
                            .map(|member| {
                                let mut look = self.tab_look(
                                    member,
                                    &ctx,
                                    Some((entry.color.as_deref(), group.surface.bg)),
                                    &theme,
                                    window,
                                );
                                look.width = grouped_tab_width(look.natural, room, width);
                                look
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    parts.push(RowPart::Group(Box::new(group), members));
                }
            }
            (Some(_), _) => {
                let mut looks: Vec<TabLook> = listed
                    .iter()
                    .map(|tab| self.tab_look(tab, &ctx, None, &theme, window))
                    .collect();
                for look in &mut looks {
                    // The members of a split stand in one tray: nothing between them, and a
                    // little more after the last.
                    look.margin = match &look.tile {
                        Some(tile) => {
                            tile_outline(
                                &theme,
                                tile.index,
                                tile.visible,
                                tile.joined_left,
                                tile.joined_right,
                                true,
                            )
                            .margin_right
                        }
                        None => TAB_MARGIN,
                    };
                }
                let margins: f32 = looks.iter().map(|look| look.margin).sum();
                let each = flat_tab_width(looks.len(), margins, available, width);
                for mut look in looks {
                    look.width = each;
                    parts.push(RowPart::Tab(Box::new(look)));
                }
            }
            (None, _) => {
                let each = independent_tab_width(viewport_width(window));
                for tab in &listed {
                    let mut look = self.tab_look(tab, &ctx, None, &theme, window);
                    look.width = each;
                    parts.push(RowPart::Tab(Box::new(look)));
                }
            }
        }

        let items: Vec<RowItem> = parts
            .iter()
            .map(|part| match part {
                RowPart::Tab(look) => RowItem::Tab {
                    id: look.tab.id.clone(),
                    width: look.width,
                    margin: look.margin,
                },
                RowPart::Group(group, members) => RowItem::Group {
                    front: group.front.id.clone(),
                    header: group.header_width,
                    sticky: group.sticky,
                    tabs: members
                        .iter()
                        .map(|look| (look.tab.id.clone(), look.width))
                        .collect(),
                },
            })
            .collect();
        let row_layout = RowLayout::of(&items);
        let spots = parts
            .iter()
            .filter_map(|part| match part {
                RowPart::Group(group, _) => Some(group.spot()),
                RowPart::Tab(_) => None,
            })
            .collect();
        self.strip.spots.insert(ctx.key.clone(), spots);
        // FLIP: tabs whose place changed slide there from their old slots.
        if self.update_tab_slides(&ctx.key, row_layout.slide_order()) {
            window.request_animation_frame();
        }
        let inset = group_inset(scroll_state.can_scroll_left);
        self.reveal_active_tab(
            &ctx,
            &row_layout,
            current_group.as_deref(),
            reveal_room(width, actions_width),
            &scroll,
        );
        let scroll_left = -muxus_ui::zoom::unzoom(scroll.offset().x);

        let mut strip = div()
            .id(ElementId::Name(format!("tab-strip-{}", ctx.key).into()))
            .relative()
            .flex()
            .flex_none()
            .items_start()
            .h(px(layout::TAB_STRIP_HEIGHT))
            .bg(p.sidebar)
            .overflow_hidden();
        if !shared {
            // The line under a row inside a pane lies in the row's last pixel, and the active
            // tab's line on it. A row on the canvas has none: the sheets under it have an edge
            // of their own.
            strip = strip.child(div().absolute().left_0().right_0().bottom_0().h(px(1.)).bg(
                if focused {
                    alpha(p.text.primary, 0.18)
                } else {
                    p.divider
                },
            ));
        }
        // The tabs scroll sideways when they do not fit.
        let mut row = div()
            .id(ElementId::Name(format!("tab-row-{}", ctx.key).into()))
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .items_start()
            .overflow_x_scroll()
            .track_scroll(&scroll);
        // `handleWheel`: the wheel scrolls them wherever on the row it turns, over the name of
        // a group and over the row's buttons as over a tab, and by what it says, once. So one
        // listener lies over all of the row and takes the wheel ahead of the tabs' own
        // scrolling, which would move them a second time. It takes nothing else: what lies
        // under it is pointed at and pressed as before.
        let wheel = div().absolute().inset_0().on_scroll({
            let scroll = scroll.clone();
            cx.listener(
                move |_, event: &muxus_ui::gpui_kit::ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    // A row that fits stays where it is.
                    let reach = muxus_ui::zoom::unzoom(scroll.max_offset().x);
                    if reach <= TAB_SCROLL_TOLERANCE {
                        return;
                    }
                    let delta = event.delta.pixel_delta(window.line_height());
                    let step = wheel_delta(
                        muxus_ui::zoom::unzoom(delta.x),
                        muxus_ui::zoom::unzoom(delta.y),
                    );
                    if step != 0. {
                        scroll_row_by(&scroll, -step);
                        cx.notify();
                    }
                },
            )
        });
        {
            // A press anywhere in the row brings the focus to it, and so to its tab view; the
            // keyboard stays where it was.
            let (pane, view) = (ctx.pane_id.clone(), ctx.view_id.clone());
            strip = strip.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.focus_strip(&pane, view.as_deref(), cx);
                }),
            );
            let (pane, view) = (ctx.pane_id.clone(), ctx.view_id.clone());
            strip = strip.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    // Tabs handle their own menu first; this one belongs to the pane.
                    this.focus_strip(&pane, view.as_deref(), cx);
                    if view.is_none() && !this.tabs.is_grouped() {
                        this.menu = Some(ShellMenu::Pane {
                            pane_id: pane.clone(),
                            position: event.position,
                        });
                    }
                    cx.notify();
                }),
            );
        }
        // What the row takes of a drag is the drops' (`ui::tab_drag`): a tab, hosts, a listed
        // session and the tools of the rail.
        strip = self.strip_drops(strip, &ctx.pane_id, !shared, window, cx);
        let drop = self
            .tab_motion
            .drop
            .clone()
            .filter(|drop| drop.pane_id == ctx.pane_id);
        let landing = |id: &str, group: bool| {
            drop.as_ref()
                .filter(|drop| drop.group == group && drop.target.as_deref() == Some(id))
                .map(|drop| drop.edge)
        };
        let indicator = |id: &str| landing(id, false);
        for part in &parts {
            match part {
                RowPart::Tab(look) => {
                    row =
                        row.child(self.render_tab(look, indicator(&look.tab.id), &ctx, &theme, cx));
                }
                RowPart::Group(group, members) => {
                    let tabs: Vec<AnyElement> = members
                        .iter()
                        .map(|look| {
                            self.render_tab(look, indicator(&look.tab.id), &ctx, &theme, cx)
                        })
                        .collect();
                    let shift = row_layout
                        .groups
                        .iter()
                        .find(|slot| slot.front == group.front.id)
                        .map_or(0., |slot| slot.header_shift(scroll_left, inset));
                    row = row.child(self.render_group(
                        group,
                        tabs,
                        shift,
                        landing(&group.front.id, true),
                        &ctx,
                        &theme,
                        cx,
                    ));
                }
            }
        }
        if drop.as_ref().is_some_and(|drop| drop.target.is_none()) {
            row = row.child(
                drop_line(&theme)
                    .flex_none()
                    .h(px(ROW_HEIGHT - 14.))
                    .mt(px(7.))
                    .ml(px(-1.)),
            );
        }
        // Nothing to press here.
        row = row.child(div().flex_1().min_w(px(4.)).h_full());

        let mut tabs_area = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(row);
        // For the two arrows: a right click lists every tab of the row.
        let list_all = {
            let (pane, shell) = (ctx.pane_id.clone(), cx.entity().downgrade());
            move |position: Point<Pixels>, _: &mut Window, cx: &mut App| {
                let _ = shell.update(cx, |this, cx| {
                    this.menu = Some(ShellMenu::AllTabs {
                        pane_id: pane.clone(),
                        position,
                    });
                    cx.notify();
                });
            }
        };
        if scroll_state.can_scroll_left {
            let scroll = scroll.clone();
            tabs_area = tabs_area.child(earlier_tabs_button(
                &theme,
                &ctx.key,
                ROW_HEIGHT,
                move |window, _| {
                    let width = muxus_ui::zoom::unzoom(scroll.bounds().size.width);
                    scroll_row_by(&scroll, -scroll_step(width));
                    window.refresh();
                },
                list_all.clone(),
            ));
        }
        if scroll_state.can_scroll_right {
            let scroll = scroll.clone();
            tabs_area = tabs_area.child(later_tabs_button(
                &theme,
                &ctx.key,
                ROW_HEIGHT,
                move |window, _| {
                    let width = muxus_ui::zoom::unzoom(scroll.bounds().size.width);
                    scroll_row_by(&scroll, scroll_step(width));
                    window.refresh();
                },
                list_all,
            ));
        }
        self.strip.rows.insert(ctx.key.clone(), row_layout);
        // A tab of a split can be let go over the buttons to leave it.
        let actions = actions.children(self.separate_hint(&ctx, actions_width, &theme));
        strip
            .child(tabs_area)
            .child(actions)
            .child(wheel)
            .into_any_element()
    }

    /// The focus comes to a row of tabs, and so to its tab view (`focusStrip`).
    pub(crate) fn focus_strip(
        &mut self,
        pane_id: &str,
        view_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        match view_id {
            Some(view) if self.tabs.view_id != view => {
                self.tabs.focus_tab_view(view);
                cx.notify();
            }
            None if self.tabs.active_pane_id != pane_id => {
                self.tabs.focus_pane(pane_id);
                cx.notify();
            }
            _ => {}
        }
    }

    pub(crate) fn active_tab_of(&self, pane_id: &str) -> Option<String> {
        let flat = flatten_pane_layout(&self.tabs.root);
        flat.panes
            .into_iter()
            .find(|entry| entry.pane.id == pane_id)
            .and_then(|entry| entry.pane.active_tab_id)
    }

    pub(crate) fn split_pane(
        &mut self,
        pane_id: &str,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) {
        self.tabs.focus_pane(pane_id);
        self.split_active_pane_here(direction, cx);
        self.tabs_changed(cx);
    }

    /// `showTab`: a tab comes to the front. One already there changes nothing, and the press
    /// may have put the keyboard on the tab: it goes back to what the tab shows.
    pub(crate) fn show_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.tabs.tab(id).map(|tab| tab.pane_id.clone());
        let in_front = pane.is_some_and(|pane| self.active_tab_of(&pane).as_deref() == Some(id));
        self.tabs.activate(id);
        if in_front {
            self.focus_tab_content(id, window, cx);
        }
        cx.notify();
    }

    /// Before a frame is drawn: the picture of the WSL distribution each local tab runs in.
    /// Only Windows has any.
    pub(crate) fn sync_shell_pictures(&mut self, cx: &App) {
        self.strip.pictures = self
            .tabs
            .tabs
            .iter()
            .filter_map(|tab| {
                let SessionProfile::Local(local) = tab.profile.as_ref()? else {
                    return None;
                };
                let picture =
                    local_shell_picture(local.shell.as_deref(), local.args.as_deref(), cx)?;
                Some((tab.id.clone(), picture))
            })
            .collect();
    }

    /// Whether the tab is drawn with the picture of a WSL distribution.
    #[cfg(test)]
    pub(crate) fn has_shell_picture(&self, tab_id: &str) -> bool {
        self.strip.pictures.contains_key(tab_id)
    }

    /// A tab's icon as it is drawn (`TabMark`, `GroupMark`): a WSL tab shows its
    /// distribution's own picture, as Windows Terminal does. The mark of a Rex or tmux
    /// session stays.
    pub(crate) fn tab_mark(
        &self,
        tab_id: &str,
        glyph: &TabGlyph,
        size: f32,
        color: Hsla,
        theme: &Theme,
    ) -> AnyElement {
        match self.strip.pictures.get(tab_id) {
            Some(picture) if !matches!(glyph, TabGlyph::Kept(_)) => {
                picture_icon(picture.clone(), size).into_any_element()
            }
            _ => glyph_icon(glyph, size, color, theme),
        }
    }

    /// `TabMark`: the icon of a tab, in its row and on the heading of its pane. Under a group's
    /// name (`grouped`) the name says the host, and the tab what its pane holds.
    pub(crate) fn tab_glyph(&self, tab: &TerminalTab, grouped: bool) -> TabGlyph {
        muxus_app::state::tab_strip::tab_icon(
            tab,
            grouped,
            &self.catalog.ssh.hosts,
            &self.catalog.profiles,
        )
    }

    /// What a tab shows in its row this frame, but for its width, which its row decides.
    /// `group` is the color and the surface of the group it stands under, when it stands
    /// under one.
    fn tab_look(
        &self,
        tab: &TerminalTab,
        ctx: &RowContext,
        group: Option<(Option<&str>, Hsla)>,
        theme: &Theme,
        window: &Window,
    ) -> TabLook {
        let mark = ctx.labels.get(&tab.id);
        // A group's label wears its host's color, so a tab in it shows only a color of its own.
        let color = match group {
            Some((group_color, _)) => color_in_group(tab, group_color),
            None => tab.color.as_deref(),
        };
        let mut extras = Vec::new();
        if tab.pinned {
            extras.push(Extra::Pin);
        }
        if self.paste_progress(&tab.id).is_some() {
            extras.push(Extra::Paste);
        }
        if self.program_status_badge(&tab.id, theme).is_some() {
            extras.push(Extra::Badge);
        }
        if tab.login_sequence.is_some() {
            extras.push(Extra::Login);
        }
        if ctx.multi_exec.iter().any(|id| id == &tab.id) {
            extras.push(Extra::MultiExec(ctx.multi_exec.len() >= 2));
        }
        let tile = mark.and_then(|mark| {
            let tile = mark.tile.as_ref()?;
            Some(TileLook {
                index: tile.index,
                visible: tile.visible,
                joined_left: mark.joined_left,
                joined_right: mark.joined_right,
            })
        });
        let title = strip_title(tab, ctx.mode);
        // Only a tab under a group's name is as wide as what it shows.
        let natural = if ctx.mode == StripMode::Grouped {
            let text = label(title.clone())
                .size(13.)
                .weight(450.)
                .tracking(-0.1)
                .natural_width(window);
            let outline = if tile.is_some() { 2. } else { 0. };
            let after: f32 = extras.iter().map(|extra| 6. + extra.width()).sum();
            outline + 10. + 18. + 6. + text + after + 6. + 22. + 6.
        } else {
            0.
        };
        TabLook {
            active: ctx.active_id.as_deref() == Some(tab.id.as_str()),
            width: 0.,
            margin: 0.,
            natural,
            number: mark.map(|mark| mark.number),
            tile,
            color: color.and_then(try_hex),
            group_bg: group.map(|(_, bg)| bg),
            title,
            hint: tab_hint(tab, mark, &self.tabs.tabs),
            glyph: self.tab_glyph(tab, ctx.mode == StripMode::Grouped),
            extras,
            in_group: group.is_some(),
            tab: tab.clone(),
        }
    }

    fn render_tab(
        &self,
        look: &TabLook,
        indicator: Option<Edge>,
        ctx: &RowContext,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &look.tab;
        let p = theme.palette;
        let flat = ctx.mode == StripMode::Flat;
        let shared = ctx.mode != StripMode::Independent;
        let active = look.active;
        let gone = tab.status == TabStatus::Closed;
        let unread = self.tabs.unread_output_ids.contains(&tab.id);
        let surface = tab_surface(theme, active, look.color, ui_mode(ctx.mode), look.group_bg);
        // A tab at rest in the flat strip stays distinct from the strip.
        let rest = |bg: Hsla| {
            if flat && !active {
                flat_rest_surface(theme, bg)
            } else {
                bg
            }
        };
        let on_screen = look.tile.is_some_and(|tile| tile.visible);
        // The title and an icon without a color of its own take this.
        let ink = if gone {
            p.text.disabled
        } else if ctx.lit && (active || on_screen) {
            p.text.primary
        } else {
            p.text.secondary
        };
        let icon_ink = surface.ink.filter(|_| !gone).unwrap_or(ink);
        let group: SharedString = format!("tab-{}", tab.id).into();
        let dragging = self.tab_motion.dragging.is_some();

        // Tab numbers stand in for the icons while the modifier is held (or always).
        let show_number = look.number.is_some()
            && match self.prefs.tab_number_visibility {
                TabNumberVisibility::Always => true,
                TabNumberVisibility::Shortcut => self.alt_held,
            };
        // A tab shows its connection only when something is off: a ring in place of the icon
        // while it connects, and a dot once the session is interrupted or gone.
        let glyph = if tab.status == TabStatus::Connecting {
            div()
                .flex()
                .flex_none()
                .m(px(2.))
                .child(
                    CircularProgress::new(
                        ElementId::Name(format!("tab-connecting-{}", tab.id).into()),
                        12.,
                        icon_ink,
                    )
                    .thickness(6.),
                )
                .into_any_element()
        } else {
            self.tab_mark(&tab.id, &look.glyph, 16., icon_ink, theme)
        };
        let mut mark = div()
            .id(ElementId::Name(format!("tab-icon-{}", tab.id).into()))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .w(px(18.))
            .h(px(16.))
            .child(
                div()
                    .flex()
                    .when(show_number, |glyph| glyph.invisible())
                    .child(glyph),
            );
        if show_number {
            let selector = format!("tab-number-{}", tab.id);
            mark = mark.child(
                div()
                    .debug_selector(move || selector)
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        label(look.number.unwrap_or_default().to_string())
                            .size(11.)
                            .weight(600.)
                            .line_height(15.)
                            .tabular_nums()
                            .color(icon_ink)
                            .no_truncate(),
                    ),
            );
        }
        if let Some(trouble) = trouble(tab.status) {
            // 5px at right 1 / bottom 1 of the icon, ringed 1px in the color behind it.
            mark = mark.child(
                div()
                    .absolute()
                    .right_0()
                    .bottom_0()
                    .size(px(7.))
                    .rounded_full()
                    .bg(rest(surface.bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(5.))
                            .rounded_full()
                            .bg(theme.status_text_color(match trouble {
                                Trouble::Warning => Status::Warning,
                                Trouble::Error => Status::Error,
                            })),
                    ),
            );
        }
        if tab.status != TabStatus::Idle {
            let (tip, probe) = tip_below(tab_status_label(tab));
            mark = mark.tooltip(tip).child(probe);
        }

        // A long host name is cut in its middle, except in a tab with room for hardly more
        // than its end. That goes by the tab and not by the room for the name, which the
        // close button takes some of: the name would change under the pointer.
        let title = if ctx.mode != StripMode::Grouped && named_by_host(tab) {
            host_name(look.title.clone()).narrow(if look.width <= 100. { f32::MAX } else { 0. })
        } else {
            label(look.title.clone())
        };
        let title_anchor = self.strip.title_anchor(&tab.id);
        let mut title_box = div()
            .id(ElementId::Name(format!("tab-title-{}", tab.id).into()))
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .child(
                // Flat weight on purpose: the surface already marks the active tab, and a
                // weight jump would measure the title anew on every switch.
                title
                    .size(13.)
                    .weight(450.)
                    .line_height(18.59)
                    .tracking(-0.1)
                    .color(ink)
                    .grow(),
            )
            .child(bounds_probe(&title_anchor));
        if !dragging {
            // What it is called with its folder, and under that the split it is part of.
            let mut lines = look.hint.lines().map(str::to_owned);
            let first = lines.next().unwrap_or_default();
            let more: Vec<SharedString> = lines.map(SharedString::from).collect();
            title_box = title_box.tooltip(Tooltip::card(
                first,
                more,
                Some(title_anchor),
                TipPlacement::Top,
            ));
        }

        let id = tab.id.clone();
        let geometry = self.geometry.clone();
        // The box of a tab is its outline's too (`getBoundingClientRect`), and what is laid
        // over a box covers only what lies inside its border: the probe reaches out over
        // the outline a tab of a split wears.
        let outlined = look.tile.as_ref().map(|tile| {
            let outline = tile_outline(
                theme,
                tile.index,
                tile.visible,
                tile.joined_left,
                tile.joined_right,
                flat,
            );
            (outline.left_edge, outline.right_edge)
        });
        let over = |edge: bool| px(if edge { -1. } else { 0. });
        let (probe_y, probe_left, probe_right) = match outlined {
            Some((left, right)) => (over(true), over(left), over(right)),
            None => (over(false), over(false), over(false)),
        };
        let hover_bg = surface.hover_bg.map(rest);
        // The pointer is on the tab, or on the heading of its pane (`StripState::hover`), or
        // was when it took the tab along (`TabMotion::holds`).
        let held = self.tab_motion.holds(&tab.id);
        let pointed = held || self.strip.is_hovered(&tab.id);
        // Its menu is open (`aria-expanded`), or (`tabLinksSx`) it is the tab of a pane on
        // screen and the pointer is on either of the two: the pane's sheet is outlined with it.
        let menu_open =
            matches!(&self.menu, Some(ShellMenu::Tab { tab_id, .. }) if *tab_id == tab.id);
        let ringed = menu_open || (on_screen && pointed);
        // The copy a dragged tab leaves in its row is dimmed as one picture in the client
        // (`opacity: 0.4` of the tab). Here everything drawn is dimmed by itself, and what
        // lies under something else shows through it: the outline over the border over the
        // surface came out darker than the client's. So the copy's surface is drawn in
        // pieces that do not lie over one another: the surface inside the outline, and the
        // outline alone.
        let copy = self.tab_motion.dragging.as_deref() == Some(tab.id.as_str());
        let copy_pieces = copy.then(|| {
            let fill = match hover_bg {
                Some(bg) if held => Some(bg),
                _ => surface.paints_bg.then(|| rest(surface.bg)),
            };
            let (radii, sides, seam) = match &look.tile {
                Some(tile) => {
                    let outline = tile_outline(
                        theme,
                        tile.index,
                        tile.visible,
                        tile.joined_left,
                        tile.joined_right,
                        flat,
                    );
                    let sides = (outline.left_edge, outline.right_edge);
                    (outline.radii, Some(sides), outline.seam.is_some())
                }
                None => ([surface.radius.unwrap_or(0.); 4], None, false),
            };
            copy_surface(
                &tab.id,
                fill,
                ringed.then_some(p.primary.main),
                radii,
                sides,
                seam,
            )
        });
        let (copy_fill, copy_ring) = copy_pieces.unwrap_or((None, None));
        let mut el = div()
            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
            .group(group.clone())
            .relative()
            // Sliding to a new place (FLIP): offset from its slot, easing to 0.
            .left(px(self.tab_slide_offset(&ctx.key, &tab.id)))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(if flat { 4. } else { 6. }))
            .w(px(look.width))
            .cursor(CursorStyle::OpenHand)
            // A tab stop: Enter or Space brings the tab to the front; the pointer leaves the
            // keyboard where it was.
            .tab_stop(true)
            .focusable()
            .children(copy_fill)
            .child(
                canvas(
                    {
                        let id = id.clone();
                        move |bounds, _, _| {
                            geometry.tabs.borrow_mut().insert(id.clone(), bounds);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top(probe_y)
                .bottom(probe_y)
                .left(probe_left)
                .right(probe_right),
            )
            .child(mark)
            .child(title_box);
        el = if !shared {
            el.h(px(ROW_HEIGHT)).border_r_1().border_color(p.divider)
        } else if look.in_group {
            el.h(px(SHARED_TAB_HEIGHT))
        } else {
            el.h(px(SHARED_TAB_HEIGHT)).mt(px(4.)).mr(px(look.margin))
        };
        if surface.paints_bg && !copy {
            el = el.bg(rest(surface.bg));
        }

        let mut shadows = Vec::new();
        match &look.tile {
            // The outline is all a split adds: the surface inside stays the tab's own.
            Some(tile) => {
                let outline = tile_outline(
                    theme,
                    tile.index,
                    tile.visible,
                    tile.joined_left,
                    tile.joined_right,
                    flat,
                );
                // Its split is under the pointer: the outline takes the split's color.
                let edge = if ctx.hovered_layout == Some(tile.index) {
                    outline.accent
                } else {
                    outline.edge
                };
                // The outline of the copy of a dragged tab is a piece of its own.
                let edge = if copy_ring.is_some() {
                    alpha(edge, 0.)
                } else {
                    edge
                };
                let [top_left, top_right, bottom_right, bottom_left] = outline.radii;
                el = el
                    .border_t_1()
                    .border_b_1()
                    .when(outline.left_edge, |el| el.border_l_1())
                    .when(outline.right_edge, |el| el.border_r_1())
                    .border_color(edge)
                    .rounded_tl(px(top_left))
                    .rounded_tr(px(top_right))
                    .rounded_br(px(bottom_right))
                    .rounded_bl(px(bottom_left));
                if let Some(seam) = outline.seam.filter(|_| copy_ring.is_none()) {
                    el = el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(1.))
                            .bg(seam),
                    );
                }
            }
            None => {
                if let Some(radius) = surface.radius {
                    el = el.rounded(px(radius));
                }
                // A shadow is drawn under the whole of its box here, and would show through
                // the dimmed copy of a dragged tab.
                if let Some(color) = surface.shadow.filter(|_| !copy) {
                    shadows.push(BoxShadow {
                        color,
                        offset: point(px(0.), px(1.)),
                        blur_radius: px(3.),
                        spread_radius: px(0.),
                        inset: false,
                    });
                }
            }
        }
        // The tabs of a split wear its color with the pointer on one of them, and a tab of
        // equal width lends the room of its close button to its title until then: both
        // change what is laid out, which the pointer alone does not.
        let hovered = id.clone();
        el = el.on_hover(cx.listener(move |this, over: &bool, _, cx| {
            if this.strip.hover(&hovered, *over) {
                cx.notify();
            }
        }));
        if ringed && !copy {
            shadows.push(ring(p.primary.main));
        }
        if !shadows.is_empty() {
            el = el.shadow(shadows.clone());
        }
        if let Some(bg) = hover_bg.filter(|_| !copy) {
            el = if held {
                el.bg(bg)
            } else {
                el.hover(move |s| s.bg(bg))
            };
        }
        el = el.focus_visible({
            let focus = alpha(p.text.primary, 0.5);
            move |s| {
                let mut all = shadows.clone();
                all.push(ring(focus));
                s.shadow(all)
            }
        });

        for extra in &look.extras {
            el = match extra {
                Extra::Pin => el.child(svg_pin(13., p.text.secondary)),
                Extra::Paste => match self.paste_progress(&tab.id) {
                    Some(progress) => el.child(tab_paste_progress(&tab.id, progress, theme, cx)),
                    None => el,
                },
                Extra::Badge => el.children(self.program_status_badge(&tab.id, theme)),
                Extra::Login => match &tab.login_sequence {
                    Some(login) => {
                        let (tip, probe) = tip_below(format!(
                            "Login sequence, step {} of {}: {}",
                            login.step, login.steps, login.detail
                        ));
                        el.child(
                            div()
                                .id(ElementId::Name(format!("tab-login-{}", tab.id).into()))
                                .flex()
                                .flex_none()
                                .tooltip(tip)
                                .child(icon("LoginOutlined", 14., p.info.main).with_animation(
                                    ElementId::Name(format!("tab-login-pulse-{}", tab.id).into()),
                                    Animation::new(std::time::Duration::from_millis(1200)).repeat(),
                                    // `muxus-pulse`: down to 0.35 halfway, ease-in-out.
                                    |icon, delta| {
                                        let wave =
                                            (1. - (delta * std::f32::consts::TAU).cos()) / 2.;
                                        icon.opacity(1. - 0.65 * wave)
                                    },
                                ))
                                .child(probe),
                        )
                    }
                    None => el,
                },
                Extra::MultiExec(mirroring) => {
                    let (tip, probe) = tip_below(if *mirroring {
                        "Input is mirrored with this terminal"
                    } else {
                        "Selected for multi-execution"
                    });
                    el.child(
                        div()
                            .id(ElementId::Name(format!("tab-multi-exec-{}", tab.id).into()))
                            .flex()
                            .flex_none()
                            .tooltip(tip)
                            .child(icon(
                                "PodcastsOutlined",
                                14.,
                                if *mirroring {
                                    p.warning.main
                                } else {
                                    p.action.disabled
                                },
                            ))
                            .child(probe),
                    )
                }
            };
        }

        // Unread output shows where the close button appears, and makes way for it.
        let close_id = tab.id.clone();
        let close_label = self.tab_close_label(tab);
        let close = IconButton::new(
            ElementId::Name(format!("close-tab-{}", tab.id).into()),
            "Close",
        )
        .icon_size(14.)
        .padding(4.)
        .tooltip(close_label)
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.request_close_tab_terminal(&close_id, window, cx);
        }));
        let mut end = div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(22.));
        // At a fixed tab width, the hidden close button's space is lent to the title.
        end = end.w(px(match (flat && !active && !pointed, unread) {
            (true, true) => 12.,
            (true, false) => 0.,
            (false, _) => 22.,
        }));
        if unread && !active && !pointed {
            end = end.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(7.)).rounded_full().bg(p.primary.main)),
            );
        }
        end = if active {
            end.child(close)
        } else {
            end.child(
                div()
                    .flex()
                    .flex_none()
                    .when(!pointed, |close| close.invisible())
                    .child(close.skip_tab()),
            )
        };
        el = el.child(end);

        if !shared {
            // The line of the tab in front, on the line under the row.
            el = el.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-1.))
                    .h(px(2.))
                    .bg(surface.ink.unwrap_or(p.text.primary))
                    .when(!(active && ctx.focused), |line| line.invisible()),
            );
        }
        // A tab from another row or window lands on this side of it.
        if let Some(edge) = indicator {
            let inset = insertion_line(theme).inset;
            let line = drop_line(theme).absolute().top(px(inset)).bottom(px(inset));
            el = el.child(match edge {
                Edge::Before => line.left_0(),
                Edge::After => line.right_0(),
            });
        }
        // What letting go on the middle of the tab would do, named over it.
        el = el.children(self.strip_hint_on(&tab.id, false, theme));
        // The strip copy stays in place, dimmed, while its drag image follows the pointer, the
        // way browser tabs behave.
        if copy {
            el = el.children(copy_ring).opacity(0.4);
        }

        let dragged = DraggedTab {
            tab_id: tab.id.clone(),
            title: look.title.clone().into(),
            icon: glyph_asset(&look.glyph),
        };
        let shell = cx.entity().downgrade();
        let (click_id, middle_id, menu_id, key_id, drop_id) =
            (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let drop_pane = ctx.pane_id.clone();
        el.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.show_tab(&click_id, window, cx);
                // A double click renames the tab.
                if event.click_count() == 2 {
                    this.open_rename_tab(&click_id, window, cx);
                }
            }))
            // Middle click closes, the browser-tab convention.
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    this.request_close_tabs(vec![middle_id.clone()], window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // The menu gives the keyboard back to where it was.
                    window.prevent_default();
                    cx.stop_propagation();
                    this.open_tab_menu(&menu_id, Some(event.position), cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.key == "menu" || (keys.key == "f10" && keys.modifiers.shift) {
                    cx.stop_propagation();
                    this.open_tab_menu(&key_id, None, cx);
                }
            }))
            .on_drag(dragged, move |dragged, _, _, cx| {
                let _ = shell.update(cx, |shell, cx| shell.tab_drag_started(&dragged.tab_id, cx));
                cx.new(|_| DraggedTabView(dragged.clone()))
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                cx.stop_propagation();
                let edge = geometry_edge(&this.geometry, &drop_id, window);
                this.drop_tab(&dragged.tab_id, &drop_pane, Some(&drop_id), edge, cx);
            }))
            .into_any_element()
    }

    /// `openMenu`: a tab's menu, under the tab: at the pointer's place along the row for a
    /// right click, at the tab's start for the menu key. The tab's edges count in whole
    /// pixels (`Math.round(rect.bottom) + 3`, `Math.round(rect.left)`).
    pub(crate) fn open_tab_menu(
        &mut self,
        tab_id: &str,
        pointer: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let bounds = self.geometry.tabs.borrow().get(tab_id).copied();
        let position = match (bounds, pointer) {
            (Some(bounds), Some(pointer)) => point(pointer.x, bounds.bottom().round() + px(3.)),
            (Some(bounds), None) => point(bounds.left().round(), bounds.bottom().round() + px(3.)),
            (None, pointer) => pointer.unwrap_or_default(),
        };
        self.menu = Some(ShellMenu::Tab {
            tab_id: tab_id.to_owned(),
            position,
        });
        cx.notify();
    }
}

/// The insertion line a dragged tab lands at (`insertionLineSx`): 2px of the primary color
/// with a glow.
pub(crate) fn drop_line(theme: &Theme) -> Div {
    let line = insertion_line(theme);
    div()
        .w(px(line.width))
        .rounded(px(line.radius))
        .bg(line.color)
        .shadow(vec![BoxShadow {
            color: line.glow,
            offset: point(px(0.), px(0.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
            inset: false,
        }])
}

/// Which side of tab `target` the pointer is on (`dropEdge`).
pub(crate) fn geometry_edge(geometry: &PaneGeometry, target: &str, window: &Window) -> Edge {
    geometry
        .tabs
        .borrow()
        .get(target)
        .map(|bounds| {
            if window.mouse_position().x < bounds.center().x {
                Edge::Before
            } else {
                Edge::After
            }
        })
        .unwrap_or(Edge::After)
}

/// Where a menu opened by a click goes: the pointer, or below the control
/// pressed with the keyboard.
pub(crate) fn click_position(event: &ClickEvent) -> Point<Pixels> {
    match event {
        ClickEvent::Keyboard(keyboard) => keyboard.bounds.bottom_left(),
        _ => event.mouse_position().unwrap_or_default(),
    }
}

/// `PinIcon`: the pin glyph TabStrip.tsx draws (assets/icons/TabPin.svg).
pub(crate) fn svg_pin(size: f32, color: Hsla) -> impl IntoElement {
    icon("TabPin", size, color)
}
