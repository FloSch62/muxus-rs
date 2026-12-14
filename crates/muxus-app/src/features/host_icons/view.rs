//! The host icon picker (`HostIconPicker.tsx`): a button showing the chosen
//! icon, and a popover with a search field over the catalog's grid. One
//! control wherever a host's look is edited, beside the color swatches its
//! icon is tinted by.
//!
//! The open state, the query and the cells' focus live in keyed element
//! state, so a form only passes the value and takes the change.

use std::rc::Rc;

use muxus_ui::color::try_hex;
// The `IntoElement` derive names its paths `gpui::`.
use muxus_ui::gpui_kit::base::input::InputState;
use muxus_ui::gpui_kit::gpui;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, ElementId, Entity, FocusHandle, Focusable, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, RenderOnce, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::display::divider;
use muxus_ui::widgets::focus::{focus_visible, ripple};
use muxus_ui::widgets::menu::{self, popover_paper};
use muxus_ui::widgets::tooltip::{AnchorBounds, AnchoredTooltip, Placement, bounds_probe};
use muxus_ui::widgets::typography::{VariantExt, body2, caption, text, weight};
use muxus_ui::widgets::{TextField, scrollbar};

use super::art::host_icon_name;
use super::catalog::HOST_ICONS;
use super::picker::{
    CELL, CELL_GAP, COLUMNS, PADDING, POPOVER_WIDTH, PickerContents, PickerKey, button_label,
    chosen_entry, default_pressed,
};
use crate::model::ProfileKind;

/// Called with the icon picked, `None` for "Default".
pub type IconHandler = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// The grid's `maxHeight`.
const GRID_MAX_HEIGHT: f32 = 372.;
/// `pt: 0.75` above the grid's first row.
const GRID_TOP: f32 = 6.;
/// The "Default" row's `mt: 0.5`.
const DEFAULT_ROW_TOP: f32 = 4.;
/// A section label: `mt: 1.25`, an 18px line and `mb: 0.5`.
const SECTION_LABEL_TOP: f32 = 10.;
const SECTION_LABEL_LINE: f32 = 18.;
const SECTION_LABEL_BOTTOM: f32 = 4.;

#[derive(IntoElement)]
pub struct HostIconPicker {
    id: SharedString,
    value: Option<String>,
    mixed: bool,
    kind: ProfileKind,
    color: Option<Hsla>,
    label: SharedString,
    on_change: IconHandler,
}

impl HostIconPicker {
    pub fn new(
        id: impl Into<SharedString>,
        value: Option<&str>,
        on_change: impl Fn(Option<String>, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id: id.into(),
            value: value.map(str::to_owned),
            mixed: false,
            kind: ProfileKind::Ssh,
            color: None,
            label: "Icon".into(),
            on_change: Rc::new(on_change),
        }
    }

    /// Decides the icon shown for "Default".
    pub fn kind(mut self, kind: ProfileKind) -> Self {
        self.kind = kind;
        self
    }

    /// The host's color, which tints its icon everywhere else too.
    pub fn color(mut self, color: Option<&str>) -> Self {
        self.color = color.and_then(try_hex);
        self
    }

    /// Several hosts with different icons: nothing is chosen, not even the default.
    pub fn mixed(mut self, mixed: bool) -> Self {
        self.mixed = mixed;
        self
    }
}

struct PickerState {
    open: bool,
    search: Entity<InputState>,
    button: FocusHandle,
    /// One per cell the grid can show: "Default" and every icon.
    cells: Vec<FocusHandle>,
    anchor: AnchorBounds,
    scroll: ScrollHandle,
}

impl PickerState {
    fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().to_string()
    }

    fn focused_cell(&self, window: &Window) -> Option<usize> {
        self.cells.iter().position(|cell| cell.is_focused(window))
    }
}

fn close(state: &Entity<PickerState>, window: &mut Window, cx: &mut App) {
    let (search, button) = state.update(cx, |state, cx| {
        state.open = false;
        cx.notify();
        (state.search.clone(), state.button.clone())
    });
    search.update(cx, |search, cx| search.set_value("", window, cx));
    window.focus(&button, cx);
}

fn choose(
    state: &Entity<PickerState>,
    on_change: &IconHandler,
    icon: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) {
    on_change(icon.map(str::to_owned), window, cx);
    close(state, window, cx);
}

/// Where a cell is drawn from the top of the grid's content, as its top and
/// bottom edges, to keep the focused cell scrolled into view.
fn cell_span(contents: &PickerContents, index: usize) -> Option<(f32, f32)> {
    let mut y = GRID_TOP;
    let mut first = 0;
    if contents.show_default {
        if index == 0 {
            return Some((y + DEFAULT_ROW_TOP, y + DEFAULT_ROW_TOP + CELL));
        }
        y += DEFAULT_ROW_TOP + CELL;
        first = 1;
    }
    for (_, _, icons) in &contents.sections {
        y += SECTION_LABEL_TOP + SECTION_LABEL_LINE + SECTION_LABEL_BOTTOM;
        if index < first + icons.len() {
            let row = (index - first) / COLUMNS;
            let top = y + row as f32 * (CELL + CELL_GAP);
            return Some((top, top + CELL));
        }
        let rows = icons.len().div_ceil(COLUMNS);
        y += rows as f32 * (CELL + CELL_GAP) - CELL_GAP;
        first += icons.len();
    }
    None
}

fn focus_cell(
    state: &Entity<PickerState>,
    contents: &PickerContents,
    index: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let (cell, scroll) = {
        let state = state.read(cx);
        (state.cells.get(index).cloned(), state.scroll.clone())
    };
    let Some(cell) = cell else {
        return;
    };
    window.focus(&cell, cx);
    if let Some((top, bottom)) = cell_span(contents, index) {
        let height = f32::from(scroll.bounds().size.height);
        let offset = -f32::from(scroll.offset().y);
        let target = if top < offset {
            Some(top)
        } else if height > 0. && bottom > offset + height {
            Some(bottom - height)
        } else {
            None
        };
        if let Some(target) = target {
            scroll.set_offset(point(px(0.), px(-target.max(0.))));
        }
    }
    state.update(cx, |_, cx| cx.notify());
}

fn picker_key(key: &str) -> Option<PickerKey> {
    Some(match key {
        "left" => PickerKey::Left,
        "right" => PickerKey::Right,
        "up" => PickerKey::Up,
        "down" => PickerKey::Down,
        "home" => PickerKey::Home,
        "end" => PickerKey::End,
        _ => return None,
    })
}

impl RenderOnce for HostIconPicker {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let state = window.use_keyed_state(
            ElementId::Name(format!("{}-icon-picker", self.id).into()),
            cx,
            |window, cx| PickerState {
                open: false,
                search: cx.new(|cx| InputState::new(window, cx).placeholder("Search icons")),
                button: cx.focus_handle().tab_stop(true),
                cells: (0..=HOST_ICONS.len()).map(|_| cx.focus_handle()).collect(),
                anchor: AnchorBounds::default(),
                scroll: ScrollHandle::new(),
            },
        );
        let (open, anchor, button_focus) = {
            let state = state.read(cx);
            (state.open, state.anchor.clone(), state.button.clone())
        };
        let mixed = self.mixed;
        let value = self.value.as_deref();
        let entry = chosen_entry(value, mixed);
        let ink = self.color.unwrap_or(p.text.secondary);

        let open_state = state.clone();
        let mut button = div()
            .id(ElementId::Name(format!("{}-icon-button", self.id).into()))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .h(px(30.))
            .pl(Theme::spacing(1.))
            .pr(Theme::spacing(0.5))
            .gap(Theme::spacing(0.75))
            .rounded(px(theme.radius))
            .border_1()
            .border_color(if open { p.primary.main } else { p.divider })
            .cursor_pointer()
            .track_focus(&button_focus)
            .focus_visible(move |s| s.bg(ripple(p.text.primary, None)))
            .on_click(move |_, window, cx| {
                let search = open_state.update(cx, |state, cx| {
                    state.open = true;
                    cx.notify();
                    state.search.clone()
                });
                search.update(cx, |search, cx| search.focus(window, cx));
            });
        if !open {
            button = button.hover(move |s| s.border_color(p.text.secondary));
        }
        if !mixed {
            button = button.child(icon(
                &host_icon_name(entry.map(|entry| entry.id), self.kind),
                17.,
                ink,
            ));
        }
        button = button
            .child(text(
                button_label(value, mixed),
                body2(),
                if mixed {
                    p.text.secondary
                } else {
                    p.text.primary
                },
            ))
            .child(icon("ExpandMore", 18., p.text.secondary))
            .child(bounds_probe(&anchor));

        let mut root = div()
            .flex()
            .flex_col()
            .child(div().mb(Theme::spacing(1.)).child(text(
                self.label.clone(),
                body2().weight(weight::SEMIBOLD),
                p.text.primary,
            )))
            .child(div().flex().child(button));
        if open && let Some(bounds) = anchor.get() {
            root = root.child(self.popover(&state, bounds.bottom_left(), &theme, window, cx));
        }
        root
    }
}

impl HostIconPicker {
    fn popover(
        &self,
        state: &Entity<PickerState>,
        position: muxus_ui::gpui_kit::Point<muxus_ui::gpui_kit::Pixels>,
        theme: &Theme,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = theme.palette;
        let (search, scroll, cells) = {
            let state = state.read(cx);
            (
                state.search.clone(),
                state.scroll.clone(),
                state.cells.clone(),
            )
        };
        let query = state.read(cx).query(cx);
        let contents = Rc::new(PickerContents::new(&query));
        let entry = chosen_entry(self.value.as_deref(), self.mixed);
        let hover_ink = self.color.unwrap_or(p.text.primary);

        let mut grid = div()
            .id(ElementId::Name(format!("{}-icon-grid", self.id).into()))
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .px(px(PADDING))
            .pt(px(GRID_TOP))
            .pb(Theme::spacing(1.25));
        let mut index = 0;
        if contents.show_default {
            let pressed = default_pressed(self.value.as_deref(), self.mixed);
            let focus = &cells[index];
            let keyboard = focus_visible(focus, window);
            let (state, on_change) = (state.clone(), self.on_change.clone());
            let mut row = div()
                .id(ElementId::Name(format!("{}-icon-default", self.id).into()))
                .flex()
                .flex_none()
                .items_center()
                .w_full()
                .h(px(CELL))
                .mt(px(DEFAULT_ROW_TOP))
                .px(px(7.))
                .gap(Theme::spacing(1.))
                .rounded(px(theme.radius))
                .border_1()
                .border_color(if pressed {
                    p.primary.main
                } else {
                    Hsla::transparent_black()
                })
                .cursor_pointer()
                .track_focus(focus)
                .hover(move |s| s.bg(p.action.hover))
                .on_click(move |_, window, cx| choose(&state, &on_change, None, window, cx))
                .child(icon(
                    &host_icon_name(None, self.kind),
                    18.,
                    p.text.secondary,
                ))
                .child(text("Default", body2(), p.text.primary))
                .child(div().ml_auto().child(text(
                    "follows the connection type",
                    caption(),
                    p.text.secondary,
                )));
            if keyboard {
                row = row.bg(p.action.hover);
            }
            if pressed {
                row = row.child(icon("Check", 16., p.primary.main));
            }
            grid = grid.child(row);
            index += 1;
        }
        for (_, label, icons) in &contents.sections {
            let mut section_cells = Vec::with_capacity(icons.len());
            for host_icon in icons {
                let selected = entry.is_some_and(|entry| entry.id == host_icon.id);
                let focus = &cells[index];
                let keyboard = focus_visible(focus, window);
                let group: SharedString = format!("{}-icon-cell-{}", self.id, host_icon.id).into();
                let ink = if keyboard {
                    hover_ink
                } else if selected {
                    self.color.unwrap_or(p.primary.main)
                } else {
                    p.text.secondary
                };
                let (state, on_change, id) = (state.clone(), self.on_change.clone(), host_icon.id);
                let mut cell = div()
                    .id(ElementId::Name(group.clone()))
                    .group(group.clone())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(px(CELL))
                    .rounded(px(theme.radius))
                    .border_1()
                    .border_color(if selected {
                        p.primary.main
                    } else {
                        Hsla::transparent_black()
                    })
                    .cursor_pointer()
                    .track_focus(focus)
                    .hover(move |s| s.bg(p.action.hover))
                    .anchored_tooltip(host_icon.label, Placement::Top)
                    .on_click(move |_, window, cx| choose(&state, &on_change, Some(id), window, cx))
                    .child(
                        icon(&host_icon_name(Some(host_icon.id), self.kind), 18., ink)
                            .group_hover(group, move |s| s.text_color(hover_ink)),
                    );
                if keyboard {
                    cell = cell.bg(p.action.hover);
                }
                section_cells.push(cell.into_any_element());
                index += 1;
            }
            // `repeat(COLUMNS, CELL)` with `justify-content: space-between`: the columns
            // spread over the width the scrollbar leaves, a short last row stays in them.
            let mut cells_row = div().flex().flex_col().gap(px(CELL_GAP));
            let mut section_cells = section_cells.into_iter().peekable();
            while section_cells.peek().is_some() {
                let mut row: Vec<AnyElement> = section_cells.by_ref().take(COLUMNS).collect();
                row.resize_with(COLUMNS, || {
                    div().flex_none().size(px(CELL)).into_any_element()
                });
                cells_row = cells_row.child(div().flex().justify_between().children(row));
            }
            grid = grid
                .child(
                    div()
                        .mt(px(SECTION_LABEL_TOP))
                        .mb(px(SECTION_LABEL_BOTTOM))
                        .child(
                            text(
                                label.to_uppercase(),
                                body2()
                                    .size(10.5)
                                    .line_height(SECTION_LABEL_LINE)
                                    .tracking(0.65),
                                p.text.secondary,
                            )
                            .no_truncate(),
                        ),
                )
                .child(cells_row);
        }
        if let Some(message) = &contents.empty_message {
            grid = grid.child(
                div()
                    .flex()
                    .justify_center()
                    .py(Theme::spacing(3.))
                    .child(text(message.clone(), body2(), p.text.secondary)),
            );
        }

        let keys_state = state.clone();
        let keys_contents = contents.clone();
        let on_change = self.on_change.clone();
        let search_focus = search.read(cx).focus_handle(cx);
        let paper = popover_paper(theme)
            .id(ElementId::Name(format!("{}-icon-popover", self.id).into()))
            .w(px(POPOVER_WIDTH))
            .overflow_hidden()
            // The paper's `mt: 0.75` is not part of the box MUI keeps inside
            // the window, so near the bottom edge it hangs that much lower.
            .mb(-Theme::spacing(0.75))
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if key == "escape" {
                    cx.stop_propagation();
                    close(&keys_state, window, cx);
                    return;
                }
                if search_focus.is_focused(window) {
                    match key {
                        "enter" => {
                            // The form around the picker must not take this Enter as its submit.
                            cx.stop_propagation();
                            if let Some(id) = keys_contents.enter_choice {
                                choose(&keys_state, &on_change, Some(id), window, cx);
                            }
                        }
                        "down" => {
                            cx.stop_propagation();
                            if keys_contents.grid().cell(0).is_some() {
                                focus_cell(&keys_state, &keys_contents, 0, window, cx);
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                let Some(key) = picker_key(key) else {
                    return;
                };
                let grid = keys_contents.grid();
                if grid.cells().next().is_none() {
                    return;
                }
                cx.stop_propagation();
                let focused = keys_state.read(cx).focused_cell(window);
                if let Some(next) = grid.move_focus(focused, key) {
                    focus_cell(&keys_state, &keys_contents, next, window, cx);
                }
            })
            // A focused cell presses itself on Enter or Space (on the key's
            // release); the form around the picker must not see the key too.
            .on_key_down(|event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                }
            })
            .child(
                div().p(px(PADDING)).pb(Theme::spacing(1.)).child(
                    TextField::new(
                        ElementId::Name(format!("{}-icon-search", self.id).into()),
                        &search,
                    )
                    .start(icon("Search", SMALL, p.action.active))
                    .full_width(),
                ),
            )
            .child(divider(theme))
            .child(
                scrollbar::gutter(&scroll, theme, grid)
                    .w(px(POPOVER_WIDTH))
                    .max_h(px(GRID_MAX_HEIGHT)),
            );
        let dismiss = state.clone();
        menu::popup(
            position + point(px(0.), Theme::spacing(0.75)),
            move |window, cx| close(&dismiss, window, cx),
            paper,
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::host_icons::picker::PickerCell;

    #[test]
    fn places_each_cell_where_the_grid_draws_it() {
        let contents = PickerContents::new("");
        assert_eq!(contents.grid().cell(0), Some(PickerCell::Default));
        assert_eq!(cell_span(&contents, 0), Some((10., 42.)));
        // The general section's label, then its first row.
        assert_eq!(cell_span(&contents, 1), Some((74., 106.)));
        assert_eq!(cell_span(&contents, 9), Some((74., 106.)));
        assert_eq!(cell_span(&contents, 10), Some((110., 142.)));
        // Four general rows, then the operating systems' label.
        assert_eq!(cell_span(&contents, 37), Some((246., 278.)));
        assert_eq!(cell_span(&contents, 100), None);
    }

    #[test]
    fn starts_with_the_first_section_when_a_search_hides_default() {
        let contents = PickerContents::new("k8s");
        assert_eq!(
            contents.grid().cell(0),
            Some(PickerCell::Icon("kubernetes"))
        );
        assert_eq!(cell_span(&contents, 0), Some((38., 70.)));
    }
}
