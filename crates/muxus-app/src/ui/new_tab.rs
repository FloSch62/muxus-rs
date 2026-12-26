//! The page of a tab or a pane that is still to be filled (`NewPane` of
//! `components/EmptyPane.tsx`): a search field that has the keyboard, what the pane's own
//! host offers as cards, then the sessions that are still running and the hosts that can be
//! reached as rows, and "Add host…" at the end.
//!
//! What the page lists and what a pick does is `muxus_app::state::new_pane`. Here is how it
//! looks, what the keys do, and where the lists of other parts of Muxus come in:
//! [`AppShell::kept_host_records`] (what the hosts keep running), [`AppShell::wsl_launchers`]
//! (the WSL distributions of this computer) and [`AppShell::split_kept_session`] (another
//! terminal of a session a server keeps).

use std::collections::HashMap;
use std::time::Instant;

use muxus_app::features::environments::model::EnvironmentStatus;
use muxus_app::features::tmux::actions::act_for_tab;
use muxus_app::features::tmux::plan::{sibling_action, sibling_target};
use muxus_app::features::tmux::records::TmuxHostRecord;
use muxus_app::keymap::dispatch::SEARCH_SHORTCUTS_KEY_CONTEXT;
use muxus_app::model::SessionProfile;
use muxus_app::state::kept_tabs::tmux_source;
use muxus_app::state::new_pane::{
    self, ADD_HOST_KEY, Card, Page, PageInput, Pick, Place, Rest, Row, RowAction, WslLauncher,
};
use muxus_app::state::pane_actions::split_session;
use muxus_app::state::pane_canvas::{TabContent, tab_content};
use muxus_app::state::tab_strip::TabGlyph;
use muxus_app::state::tabs::TerminalTab;
use muxus_app::state::workspace_layout::PaneDirection;
use muxus_core::tmux::SplitSide;
use muxus_session::tmux::terminal::TmuxTarget;
use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, Focusable as _, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, point, px,
};
use muxus_ui::host_icon::host_icon;
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme};
use muxus_ui::widgets::IconButton;
use muxus_ui::widgets::focus::KeepFocus;
use muxus_ui::widgets::search_field::input_base;
use muxus_ui::zoom::unzoom;

use crate::ui::shell::AppShell;
use crate::ui::sidebar_feed::kept_hosts;
use crate::ui::strip::tip_below;

/// The widest the page gets (`maxWidth: 720`), its padding and the gap between its parts.
const MAX_WIDTH: f32 = 720.;
const PAD_X: f32 = 20.;
const PAD_Y: f32 = 24.;
const GAP: f32 = 20.;
/// The search field (`height: 40`), and the corners it shares with the cards and the lists
/// (`SECTION_RADIUS`).
const FIELD_HEIGHT: f32 = 40.;
const SECTION_RADIUS: f32 = 10.;
/// The line over a section (`height: 20, mb: 0.75`).
const HEADING_HEIGHT: f32 = 20.;
const HEADING_GAP: f32 = 6.;
/// The cards: `repeat(auto-fill, minmax(124px, 1fr))`, 8px apart, 68px high.
const CARD_MIN: f32 = 124.;
const CARD_GAP: f32 = 8.;
const CARD_HEIGHT: f32 = 68.;
/// The rows of a list, its padding inside the hairline, and the gap between its two columns.
const ROW_HEIGHT: f32 = 32.;
const ROW_RADIUS: f32 = 7.;
const LIST_PAD: f32 = 4.;
const COLUMN_GAP: f32 = 4.;
/// From this width of the pane a list of more than three rows has two columns
/// (`@container (min-width: 600px)`).
const TWO_COLUMNS_FROM: f32 = 600.;
/// What stays clear above and below an entry the arrow keys bring into view
/// (`scrollPaddingBlock`).
const SCROLL_PADDING: f32 = 12.;

/// What the pages keep between frames (the `useState` of each `NewPane`), by the tab or the
/// pane a page stands in.
#[derive(Default)]
pub struct NewTabState {
    pages: HashMap<String, PageState>,
    /// The row the pointer is on, by its page: its buttons show and its hint gives way.
    hovered: Option<(String, String)>,
}

struct PageState {
    input: Entity<InputState>,
    /// The entry Enter opens, counted through the cards and the rows (`cursor`).
    cursor: usize,
    scroll: ScrollHandle,
    /// Where each entry stands in the page as it was last laid out: its top and its bottom.
    spans: Vec<(f32, f32)>,
    _typed: Subscription,
}

/// What a page is kept by: the tab it stands in, or the pane where that has no tabs.
fn page_key(pane_id: &str, place: &Place) -> String {
    match place.replace_id() {
        Some(tab) => tab.to_owned(),
        None => format!("pane:{pane_id}"),
    }
}

/// How many cards share a row of `width` px.
fn card_columns(width: f32) -> usize {
    (((width + CARD_GAP) / (CARD_MIN + CARD_GAP)).floor() as usize).max(1)
}

/// How many columns a list of `rows` rows has in a pane `pane_width` px wide.
fn list_columns(rows: usize, pane_width: f32) -> usize {
    if pane_width >= TWO_COLUMNS_FROM && rows > 3 {
        2
    } else {
        1
    }
}

/// The fill of a card and of a list: a step off the pane, with a hairline around it
/// (`surface`).
fn surface(theme: &Theme) -> Hsla {
    let strength = if theme.palette.mode.is_dark() {
        0.04
    } else {
        0.03
    };
    alpha(theme.palette.text.primary, strength)
}

/// Marks what Enter opens (`EnterHint`).
fn enter_hint(theme: &Theme) -> Div {
    let p = theme.palette;
    div()
        .flex()
        .flex_none()
        .p(px(2.))
        .border_1()
        .border_color(p.divider)
        .rounded(px(5.))
        .child(icon("KeyboardReturn", 11., p.text.secondary))
}

/// An icon of the page: a drawing in `color`, which turns to `lit` while the pointer is
/// over the group named, or the mark of a server in its own colors.
fn glyph(
    glyph: &TabGlyph,
    size: f32,
    color: Hsla,
    lit: Option<(SharedString, Hsla)>,
    theme: &Theme,
) -> AnyElement {
    let drawing = match glyph {
        TabGlyph::Icon(name) => icon(name, size, color),
        TabGlyph::Host { chosen, kind } => host_icon(chosen.as_deref(), kind, size, color),
        TabGlyph::Kept(server) => {
            return img(TabGlyph::logo_asset(*server, theme.palette.mode.is_dark()))
                .size(px(size))
                .flex_none()
                .into_any_element();
        }
    };
    match lit {
        Some((group, lit)) => drawing
            .group_hover(group, move |s| s.text_color(lit))
            .into_any_element(),
        None => drawing.into_any_element(),
    }
}

/// A group of things to open, under a line that says where they are (`Section`).
fn section(mark: Option<AnyElement>, title: &str, body: impl IntoElement, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(HEADING_HEIGHT))
                .px(px(4.))
                .mb(px(HEADING_GAP))
                .children(mark)
                .child(
                    div().flex_1().min_w_0().child(
                        label(title.to_owned())
                            .size(12.)
                            .weight(550.)
                            .line_height(18.)
                            .color(theme.palette.text.secondary),
                    ),
                ),
        )
        .child(body)
}

impl AppShell {
    /// The page in a "New tab" (`replace`: what is picked takes the tab's place) and in a pane
    /// without tabs (`EmptyPane` with `replaceTabId`, or with nothing).
    pub(crate) fn render_empty_pane(
        &mut self,
        pane_id: &str,
        replace: Option<String>,
        pane_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let place = Place {
            pending: None,
            replace,
        };
        self.render_new_pane(pane_id, place, pane_width, window, cx)
    }

    /// The page in a pane added beside a tab, which still asks what to show of its host
    /// (`EmptyPane` with `pending`).
    pub(crate) fn render_pending_pane_page(
        &mut self,
        tab: &TerminalTab,
        pane_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let place = Place {
            pending: Some(tab.id.clone()),
            replace: None,
        };
        self.render_new_pane(&tab.pane_id, place, pane_width, window, cx)
    }

    /// Give the keyboard to the search field of a tab's page (`focusTab` on a tab that is
    /// still to be filled: its field had the keyboard last). Whether the tab has such a page.
    pub(crate) fn focus_new_tab_page(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.drop_filled_pages();
        let Some(page) = self.new_tab.pages.get(tab_id) else {
            return false;
        };
        page.input.update(cx, |input, cx| input.focus(window, cx));
        true
    }

    /// A tab that was filled, or closed, has no page any more, and neither has a pane that
    /// got a tab.
    fn drop_filled_pages(&mut self) {
        let tabs = &self.tabs;
        self.new_tab
            .pages
            .retain(|key, _| match key.strip_prefix("pane:") {
                Some(pane) => !tabs.tabs.iter().any(|tab| tab.pane_id == pane),
                None => tabs.tab(key).is_some_and(|tab| {
                    matches!(tab_content(tab), TabContent::NewTab | TabContent::Pending)
                }),
            });
    }

    /// The hosts on which something keeps sessions running, with their sessions as they were
    /// last read, in the order they were found (`useRexHostsStore((s) => s.hosts)`): the
    /// store the Hosts panel lists from. Nothing in the window reads the servers yet
    /// (`features::tmux::actions::look_for_sessions`, then `KeptHosts::remember`), so until
    /// something does the store is empty: the page lists no "Sessions" and offers tmux
    /// only where a host was not read.
    pub(crate) fn kept_host_records(&self, cx: &mut App) -> Vec<TmuxHostRecord> {
        let kept = kept_hosts(cx);
        let found = kept.order.iter();
        found
            .filter_map(|key| kept.hosts.get(key).cloned())
            .collect()
    }

    /// The shells that enter the WSL distributions of this computer, each with its
    /// distribution as a host (`useWslLauncherHosts` over the saved shells and
    /// `useWslShellProfiles`). Distributions as hosts are not in the window yet: the page
    /// lists none, and they plug in here.
    pub(crate) fn wsl_launchers(&self, _cx: &App) -> Vec<WslLauncher> {
        Vec::new()
    }

    /// What is known of each host's environments, by the host's key
    /// (`useEnvironmentsStore((s) => s.entries)`).
    fn environment_statuses(
        &mut self,
        cx: &mut Context<Self>,
    ) -> HashMap<String, EnvironmentStatus> {
        let Some(hub) = self.environments_hub(cx) else {
            return HashMap::new();
        };
        hub.read(cx)
            .store()
            .entries()
            .map(|entry| (entry.key().to_owned(), entry.status))
            .collect()
    }

    /// What the page of a pane lists right now.
    fn new_pane_page(&mut self, key: &str, place: &Place, cx: &mut Context<Self>) -> Page {
        let (query, cursor) = match self.new_tab.pages.get(key) {
            Some(page) => (page.input.read(cx).value().to_string(), page.cursor),
            None => Default::default(),
        };
        let statuses = self.environment_statuses(cx);
        let records = self.kept_host_records(cx);
        let wsl = self.wsl_launchers(cx);
        // Without a workspace to restore there is nothing to wait for.
        let workspace_ready = self
            .workspaces
            .as_ref()
            .is_none_or(|workspaces| workspaces.read(cx).state().ready);
        new_pane::page(&PageInput {
            tabs: &self.tabs,
            place,
            query: &query,
            cursor,
            ssh: &self.catalog.ssh,
            profiles: &self.catalog.profiles,
            records: &records,
            statuses: &statuses,
            preferred: self.prefs.new_terminals,
            wsl: &wsl,
            workspace_ready,
        })
    }

    /// What a page keeps, made the first time the page is drawn: its search field takes the
    /// keyboard then (`searchInput.current?.focus()` on mount).
    fn ensure_new_pane_state(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_filled_pages();
        if self.new_tab.pages.contains_key(key) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search, or user@host"));
        let typed_in = key.to_owned();
        let typed = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            // Typing starts over at the first entry.
            if matches!(event, InputEvent::Change)
                && let Some(page) = this.new_tab.pages.get_mut(&typed_in)
            {
                page.cursor = 0;
                page.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.new_tab.pages.insert(
            key.to_owned(),
            PageState {
                input,
                cursor: 0,
                scroll: ScrollHandle::new(),
                spans: Vec::new(),
                _typed: typed,
            },
        );
    }

    fn render_new_pane(
        &mut self,
        pane_id: &str,
        place: Place,
        pane_width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let key = page_key(pane_id, &place);
        self.ensure_new_pane_state(&key, window, cx);
        let page = self.new_pane_page(&key, &place, cx);
        let Some(state) = self.new_tab.pages.get(&key) else {
            return div().into_any_element();
        };
        let input = state.input.clone();
        let scroll = state.scroll.clone();
        let active_key = page.key_at(page.active(state.cursor)).to_owned();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let hovered = self
            .new_tab
            .hovered
            .as_ref()
            .filter(|(page, _)| *page == key)
            .map(|(_, row)| row.clone());

        // The page lays itself out by the width of its pane (`containerType: 'inline-size'`).
        let outer = if pane_width > 0. {
            pane_width.min(MAX_WIDTH)
        } else {
            MAX_WIDTH
        };
        let inner = (outer - 2. * PAD_X).max(0.);
        let mut spans: Vec<(f32, f32)> = Vec::with_capacity(page.len());
        let mut y = PAD_Y + FIELD_HEIGHT;

        let mut stack = div()
            .mx_auto()
            .w_full()
            .max_w(px(MAX_WIDTH))
            .px(px(PAD_X))
            .py(px(PAD_Y))
            .flex()
            .flex_col()
            .gap(px(GAP))
            .child(self.new_pane_search(&key, &place, &input, focused, &theme, cx));

        for cards in &page.sections {
            let columns = card_columns(inner);
            y += GAP + HEADING_HEIGHT + HEADING_GAP;
            let mut grid = div()
                .grid()
                .grid_cols(columns as u16)
                .gap(px(CARD_GAP))
                .w_full();
            for (index, card) in cards.cards.iter().enumerate() {
                let top = y + (index / columns) as f32 * (CARD_HEIGHT + CARD_GAP);
                spans.push((top, top + CARD_HEIGHT));
                grid = grid.child(self.new_pane_card(
                    &key,
                    &place,
                    card,
                    card.key == active_key,
                    &theme,
                    cx,
                ));
            }
            let lines = cards.cards.len().div_ceil(columns);
            y += lines as f32 * CARD_HEIGHT + lines.saturating_sub(1) as f32 * CARD_GAP;
            // This computer's mark is a size smaller than a group's (`fontSize: 15`).
            let size = match (&cards.icon, place.pending.is_some()) {
                (Some(TabGlyph::Icon(_)), false) => 15.,
                _ => 16.,
            };
            let mark = cards
                .icon
                .as_ref()
                .map(|mark| glyph(mark, size, p.text.secondary, None, &theme));
            stack = stack.child(section(mark, &cards.title, grid, &theme));
        }

        for (title, rows) in [("Sessions", &page.sessions), ("Hosts", &page.hosts)] {
            if rows.is_empty() {
                continue;
            }
            let columns = list_columns(rows.len(), pane_width);
            // The columns are as long as each other, the first the longer one.
            let per_column = rows.len().div_ceil(columns);
            y += GAP + HEADING_HEIGHT + HEADING_GAP;
            let mut list = div()
                .flex()
                .gap(px(COLUMN_GAP))
                .p(px(LIST_PAD))
                .rounded(px(SECTION_RADIUS))
                .border_1()
                .border_color(p.divider)
                .bg(surface(&theme));
            for column in rows.chunks(per_column) {
                let mut lines = div().flex_1().min_w_0().flex().flex_col();
                for (index, row) in column.iter().enumerate() {
                    let top = y + 1. + LIST_PAD + index as f32 * ROW_HEIGHT;
                    spans.push((top, top + ROW_HEIGHT));
                    lines = lines.child(self.new_pane_row(
                        &key,
                        &place,
                        row,
                        row.key == active_key,
                        hovered.as_deref() == Some(row.key.as_str()),
                        &theme,
                        cx,
                    ));
                }
                list = list.child(lines);
            }
            y += 2. * (1. + LIST_PAD) + per_column as f32 * ROW_HEIGHT;
            stack = stack.child(section(None, title, list, &theme));
        }

        if page.nothing() {
            let body2 = theme.typography.body2;
            y += GAP + body2.line_height;
            stack = stack.child(
                div().px(px(4.)).child(
                    paragraph(format!("Nothing matches “{}”", page.typed))
                        .variant(body2)
                        .color(p.text.secondary),
                ),
            );
        }

        // "Add host…" stands closer to the list above it (`mt: -1`).
        y += GAP - 8.;
        spans.push((y, y + ROW_HEIGHT));
        stack = stack.child(self.new_pane_add_host(
            &key,
            &place,
            active_key == ADD_HOST_KEY,
            &theme,
            cx,
        ));
        if let Some(state) = self.new_tab.pages.get_mut(&key) {
            state.spans = spans;
        }

        let escape_key = key.clone();
        let escape_place = place.clone();
        div()
            .id(ElementId::Name(format!("new-pane-{key}").into()))
            .debug_selector(|| format!("new-pane-{key}"))
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            // Escape gives the pane back from anywhere in it.
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.new_pane_escape(&escape_key, &escape_place, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(stack)
            .into_any_element()
    }

    /// The search field: 40px high, with the page's corners, a magnifier before what is
    /// typed, and the keys of the page while it has the keyboard.
    fn new_pane_search(
        &mut self,
        key: &str,
        place: &Place,
        input: &Entity<InputState>,
        focused: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = theme.palette;
        let group: SharedString = format!("new-pane-search-{key}").into();
        let hover = theme.components.input_hover_border;
        let mut outline = div()
            .absolute()
            .inset_0()
            .rounded(px(SECTION_RADIUS))
            .border_color(if focused { p.primary.main } else { p.divider });
        outline = if focused {
            outline.border_2()
        } else {
            outline
                .border_1()
                .group_hover(group.clone(), move |s| s.border_color(hover))
        };
        let keys_key = key.to_owned();
        let keys_place = place.clone();
        div()
            .group(group)
            .debug_selector(|| "new-pane-search".into())
            // The window's shortcuts go on working while the field has the keyboard
            // (`data-app-shortcuts`).
            .key_context(SEARCH_SHORTCUTS_KEY_CONTEXT)
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.new_pane_key(&keys_key, &keys_place, &event.keystroke.key, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(FIELD_HEIGHT))
            .px(px(14.))
            .child(outline)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .mr(px(8.))
                    .child(icon("Search", 18., p.text.secondary)),
            )
            .child(input_base(input, 14.857, false, cx))
    }

    /// One thing the pane's own host offers (a card of `Cards`).
    fn new_pane_card(
        &mut self,
        page: &str,
        place: &Place,
        card: &Card,
        chosen: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let group: SharedString = format!("new-pane-card-{page}-{}", card.key).into();
        let strong = alpha(p.text.primary, 0.32);
        let hover = if chosen {
            p.action.selected
        } else {
            p.action.hover
        };
        let ink = if chosen {
            p.text.primary
        } else {
            p.text.secondary
        };
        let selector = format!("new-pane-entry-{}", card.key);
        let pick = card.pick.clone();
        let place = place.clone();
        div()
            .id(ElementId::Name(group.clone()))
            .debug_selector(move || selector)
            .group(group.clone())
            .flex()
            .flex_col()
            .justify_between()
            .min_w_0()
            .h(px(CARD_HEIGHT))
            .p(px(10.))
            .rounded(px(SECTION_RADIUS))
            .border_1()
            .border_color(if chosen { strong } else { p.divider })
            .bg(if chosen {
                p.action.selected
            } else {
                surface(theme)
            })
            .cursor_pointer()
            .hover(move |s| s.bg(hover).border_color(strong))
            .keep_focus_on_press()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run_new_pane_pick(&place, pick.clone(), window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_start()
                    .justify_between()
                    .child(glyph(
                        &card.icon,
                        18.,
                        ink,
                        Some((group, p.text.primary)),
                        theme,
                    ))
                    .children(chosen.then(|| enter_hint(theme))),
            )
            .child(
                // The name's line is taller than what the card has left for it.
                div().flex_none().h(px(16.)).overflow_hidden().child(
                    label(card.label.clone())
                        .size(13.)
                        .weight(550.)
                        .line_height(19.5)
                        .tracking(-0.1)
                        .color(p.text.primary),
                ),
            )
            .into_any_element()
    }

    /// A session or a host to open, with what else its host offers at its end
    /// (`PickerRow`).
    #[allow(clippy::too_many_arguments)]
    fn new_pane_row(
        &mut self,
        page: &str,
        place: &Place,
        row: &Row,
        chosen: bool,
        hovered: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let body1 = theme.typography.body1;
        let id: SharedString = format!("new-pane-row-{page}-{}", row.key).into();
        let more = !row.actions.is_empty();
        let tint = row.tint.as_deref().and_then(try_hex);
        let selector = format!("new-pane-entry-{}", row.key);
        let over = (page.to_owned(), row.key.clone());
        let pick = row.pick.clone();
        let open_place = place.clone();
        let mut open = div()
            .id(ElementId::Name(format!("{id}-open").into()))
            .flex()
            .flex_1()
            .items_center()
            .min_w_0()
            .h_full()
            .pl(px(8.))
            .pr(px(6.))
            .gap(px(8.))
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .keep_focus_on_press()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run_new_pane_pick(&open_place, pick.clone(), window, cx);
            }))
            .child(glyph(
                &row.icon,
                16.,
                tint.unwrap_or(p.text.secondary),
                None,
                theme,
            ))
            .child(
                label(row.label.clone())
                    .size(13.)
                    .weight(550.)
                    .line_height(19.5)
                    .tracking(-0.1)
                    .color(p.text.primary),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .children(row.detail.clone().map(|detail| {
                        label(detail)
                            .size(12.)
                            .line_height(18.)
                            .tracking(body1.letter_spacing)
                            .color(p.text.secondary)
                    })),
            );
        // The hint gives way to the buttons of a row that shows them.
        if let Some(hint) = row.hint.clone().filter(|_| !(more && (chosen || hovered))) {
            open = open.child(
                div().flex_none().child(
                    label(hint)
                        .size(11.5)
                        .line_height(17.25)
                        .tracking(body1.letter_spacing)
                        .color(p.text.secondary)
                        .no_truncate(),
                ),
            );
        }
        if chosen {
            open = open.child(enter_hint(theme));
        }
        let mut line = div()
            .id(ElementId::Name(id.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_none()
            .items_center()
            .h(px(ROW_HEIGHT))
            .rounded(px(ROW_RADIUS))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let now = hovered.then(|| over.clone());
                if *hovered || this.new_tab.hovered.as_ref() == Some(&over) {
                    this.new_tab.hovered = now;
                    cx.notify();
                }
            }))
            .child(open);
        line = if chosen {
            line.bg(p.action.selected)
        } else {
            let hover = p.action.hover;
            line.hover(move |s| s.bg(hover))
        };
        if more {
            let mut buttons = div().flex().flex_none().pr(px(4.)).gap(px(2.));
            for (index, action) in row.actions.iter().enumerate() {
                // On a pointer device most rows never show what else they offer.
                if !(chosen || hovered || action.always_visible) {
                    continue;
                }
                buttons = buttons.child(self.new_pane_action(
                    format!("{id}-action-{index}"),
                    place,
                    row,
                    action,
                    theme,
                    cx,
                ));
            }
            line = line.child(buttons);
        }
        line.into_any_element()
    }

    /// Something else to open on a row's host: a small round button with the name as its
    /// tooltip.
    fn new_pane_action(
        &mut self,
        id: String,
        place: &Place,
        row: &Row,
        action: &RowAction,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        // What a screen reader is told (`aria-label`), and what the tests press.
        let selector = format!("{} on {}", action.label, row.label);
        let pick = action.pick.clone();
        let place = place.clone();
        let run = cx.listener(move |this, _, window, cx| {
            this.run_new_pane_pick(&place, pick.clone(), window, cx);
        });
        match &action.icon {
            TabGlyph::Icon(name) => div()
                .debug_selector(move || selector)
                .child(
                    IconButton::new(ElementId::Name(id.into()), *name)
                        .icon_size(15.)
                        .padding(4.)
                        .tooltip(action.label.clone())
                        .on_click(run),
                )
                .into_any_element(),
            // The mark of a server keeps its own colors and its own size.
            mark => {
                let (tip, probe) = tip_below(action.label.clone());
                let hover = alpha(p.action.active, p.action.hover_opacity);
                div()
                    .id(ElementId::Name(id.into()))
                    .debug_selector(move || selector)
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(24.))
                    .rounded(px(12.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .keep_focus_on_press()
                    .tooltip(tip)
                    .on_click(run)
                    .child(glyph(mark, 16., p.action.active, None, theme))
                    .child(probe)
                    .into_any_element()
            }
        }
    }

    /// "Add host…" under the lists: the last entry the arrow keys reach.
    fn new_pane_add_host(
        &mut self,
        page: &str,
        place: &Place,
        chosen: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let group: SharedString = format!("new-pane-add-host-{page}").into();
        let hover = if chosen {
            p.action.selected
        } else {
            p.action.hover
        };
        let place = place.clone();
        let mut button = div()
            .id(ElementId::Name(group.clone()))
            .debug_selector(|| format!("new-pane-entry-{ADD_HOST_KEY}"))
            .group(group.clone())
            .flex()
            .flex_none()
            .self_start()
            .items_center()
            .max_w_full()
            .h(px(ROW_HEIGHT))
            .mt(px(-8.))
            .pl(px(8.))
            .pr(px(10.))
            .gap(px(8.))
            .rounded(px(ROW_RADIUS))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .keep_focus_on_press()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run_new_pane_pick(&place, Pick::AddHost, window, cx);
            }))
            .child(glyph(
                &TabGlyph::Icon("Add"),
                16.,
                p.text.secondary,
                Some((group, p.text.primary)),
                theme,
            ))
            .child(
                div().flex_none().child(
                    label("Add host…")
                        .size(13.)
                        .weight(550.)
                        .line_height(19.5)
                        .tracking(-0.1)
                        .color(p.text.primary)
                        .no_truncate(),
                ),
            )
            .child(
                div().min_w_0().child(
                    label("SSH, Telnet, serial, RDP, VNC, gNMI, NETCONF")
                        .size(12.)
                        .line_height(18.)
                        .tracking(theme.typography.body1.letter_spacing)
                        .color(p.text.secondary),
                ),
            );
        if chosen {
            button = button.bg(p.action.selected).child(enter_hint(theme));
        }
        button.into_any_element()
    }

    /// A key in the search field: Enter opens the chosen entry, the arrows move through the
    /// cards and the rows and around their ends, Escape clears what was typed and then
    /// gives the pane back (`onKeyDown`). Whether the key was the page's.
    fn new_pane_key(
        &mut self,
        key: &str,
        place: &Place,
        pressed: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match pressed {
            "escape" => self.new_pane_escape(key, place, window, cx),
            "enter" => {
                let page = self.new_pane_page(key, place, cx);
                let cursor = self.new_tab.pages.get(key).map_or(0, |page| page.cursor);
                let pick = page.pick_at(page.active(cursor));
                self.run_new_pane_pick(place, pick, window, cx);
            }
            "down" | "up" => {
                let page = self.new_pane_page(key, place, cx);
                let Some(state) = self.new_tab.pages.get_mut(key) else {
                    return false;
                };
                state.cursor = page.step(state.cursor, pressed == "down");
                // Bring the entry into view, as near as it is (`block: 'nearest'`).
                if let Some((top, bottom)) = state.spans.get(state.cursor).copied() {
                    let offset = state.scroll.offset();
                    let shown = unzoom(state.scroll.bounds().size.height);
                    let from = -unzoom(offset.y);
                    let to = if top - SCROLL_PADDING < from {
                        top - SCROLL_PADDING
                    } else if bottom + SCROLL_PADDING > from + shown {
                        bottom + SCROLL_PADDING - shown
                    } else {
                        from
                    };
                    if shown > 0. && to != from {
                        state.scroll.set_offset(point(offset.x, px(-to.max(0.))));
                    }
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    /// The first Escape clears what was typed; the next gives the pane back.
    fn new_pane_escape(
        &mut self,
        key: &str,
        place: &Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.new_tab.pages.get_mut(key) else {
            return;
        };
        if !state.input.read(cx).value().is_empty() {
            state.cursor = 0;
            let input = state.input.clone();
            input.update(cx, |input, cx| input.set_value("", window, cx));
            cx.notify();
        } else if new_pane::give_back(&mut self.tabs, place) {
            self.tabs_changed(cx);
        }
    }

    /// Do what an entry of the page stands for, in the pane at `place`.
    pub(crate) fn run_new_pane_pick(
        &mut self,
        place: &Place,
        pick: Pick,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rest = new_pane::pick(
            &mut self.tabs,
            &mut self.launch_guard,
            &self.prefs,
            place,
            &pick,
            Instant::now(),
        );
        match rest {
            Rest::Done => {}
            Rest::AddHost => return self.add_host(None, window, cx),
            Rest::Connect { host, replace } => {
                self.connect_host(&host, replace.as_deref(), cx);
            }
            Rest::Sibling {
                tab,
                direction,
                replace,
            } => return self.split_kept_session(tab, direction, replace, cx),
        }
        self.drop_filled_pages();
        self.tabs_changed(cx);
    }

    /// Another terminal of the session a tab shows, which a server keeps
    /// (`rexSiblingProfile` and `splitSession`): the server makes the terminal first, beside
    /// the tab's own, and the tab that shows it takes the place of `replace`. tmux is asked
    /// here; a Rex server's answer plugs in beside it.
    pub(crate) fn split_kept_session(
        &mut self,
        tab_id: String,
        direction: PaneDirection,
        replace: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(&tab_id) else {
            return;
        };
        let environment = match &tab.profile {
            Some(SessionProfile::Local(local)) => local.environment.as_ref(),
            Some(SessionProfile::Ssh(ssh)) => ssh.environment.as_ref(),
            _ => None,
        };
        let Some(target) = TmuxTarget::of(environment) else {
            return;
        };
        let side = match direction {
            PaneDirection::Left => SplitSide::Left,
            PaneDirection::Right => SplitSide::Right,
            PaneDirection::Up => SplitSide::Up,
            PaneDirection::Down => SplitSide::Down,
        };
        let (Some(action), Some(backend), Some(profile)) = (
            sibling_action(&target, Some(side)),
            self.data.backend(),
            tab.profile.clone(),
        ) else {
            return;
        };
        let source = tmux_source(tab);
        cx.spawn(async move |this, cx| {
            let made = act_for_tab(&backend, source, action).await;
            let _ = this.update(cx, |this, cx| match made {
                Ok(done) => {
                    // An answer without the terminal it made is a refusal too.
                    let Some(made) = done.made else {
                        let said = match done.output.trim() {
                            "" => "tmux refused.".to_owned(),
                            said => said.to_owned(),
                        };
                        return this.show_toast(Status::Error, said, cx);
                    };
                    let environment = Some(sibling_target(&target, &made).environment());
                    let sibling = match profile {
                        SessionProfile::Local(mut local) => {
                            local.environment = environment;
                            SessionProfile::Local(local)
                        }
                        SessionProfile::Ssh(mut ssh) => {
                            ssh.environment = environment;
                            SessionProfile::Ssh(ssh)
                        }
                        other => other,
                    };
                    split_session(
                        &mut this.tabs,
                        &tab_id,
                        Some(sibling),
                        direction,
                        replace.as_deref(),
                    );
                    this.drop_filled_pages();
                    this.tabs_changed(cx);
                }
                Err(message) => this.show_toast(Status::Error, message, cx),
            });
        })
        .detach();
    }
}

/// A page as the tests of the window read it.
#[cfg(test)]
pub(crate) struct NewPaneShown {
    pub page: Page,
    /// The key of the entry Enter opens.
    pub chosen: String,
    pub typed: String,
    /// Whether the search field has the keyboard.
    pub focused: bool,
    pub place: Place,
}

#[cfg(test)]
impl AppShell {
    /// The page of a tab, or of the pane `pane:<id>` that has no tabs, if it was drawn.
    pub(crate) fn new_pane_shown(
        &mut self,
        key: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<NewPaneShown> {
        let place = match self.tabs.tab(key).map(tab_content) {
            Some(TabContent::Pending) => Place {
                pending: Some(key.to_owned()),
                replace: None,
            },
            Some(_) => Place {
                pending: None,
                replace: Some(key.to_owned()),
            },
            None => Place::default(),
        };
        let state = self.new_tab.pages.get(key)?;
        let (input, cursor) = (state.input.clone(), state.cursor);
        let page = self.new_pane_page(key, &place, cx);
        Some(NewPaneShown {
            chosen: page.key_at(page.active(cursor)).to_owned(),
            typed: input.read(cx).value().to_string(),
            focused: input.read(cx).focus_handle(cx).is_focused(window),
            page,
            place,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `repeat(auto-fill, minmax(124px, 1fr))` with 8px between the cards.
    #[test]
    fn cards_fill_the_width_of_the_page() {
        assert_eq!(card_columns(680.), 5);
        assert_eq!(card_columns(497.), 3);
        assert_eq!(card_columns(388.), 3);
        assert_eq!(card_columns(387.), 2);
        assert_eq!(card_columns(100.), 1);
        assert_eq!(card_columns(0.), 1);
    }

    /// A list has two columns in a pane of 600px and more, once it has more than three rows.
    #[test]
    fn a_long_list_in_a_wide_pane_has_two_columns() {
        assert_eq!(list_columns(11, 1079.), 2);
        assert_eq!(list_columns(4, 600.), 2);
        assert_eq!(list_columns(3, 1079.), 1);
        assert_eq!(list_columns(11, 599.), 1);
    }

    #[test]
    fn a_page_is_kept_by_its_tab_or_by_its_pane() {
        let pending = Place {
            pending: Some("tab-2".into()),
            replace: None,
        };
        let replace = Place {
            pending: None,
            replace: Some("tab-3".into()),
        };
        assert_eq!(page_key("pane-1", &pending), "tab-2");
        assert_eq!(page_key("pane-1", &replace), "tab-3");
        assert_eq!(page_key("pane-1", &Place::default()), "pane:pane-1");
    }
}
