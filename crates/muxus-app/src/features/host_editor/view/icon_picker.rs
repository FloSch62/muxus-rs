//! `HostIconPicker.tsx`: the icon a host shows in every list and on its tabs. One control
//! wherever a host's look is edited, beside the color swatches it is tinted by.
//!
//! The button shows the chosen icon and opens a popover: a search field, "Default" (the icon
//! of the connection kind) and the catalog by section. The search finds an icon by its other
//! names too ([`search_host_icons`]). Enter takes the first match of a search; the arrow keys
//! walk the cells by where they are drawn, across the sections.

use std::rc::Rc;

use muxus_core::api::SavedHostKind;
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use muxus_ui::host_icon::{
    HOST_ICON_SECTIONS, HostIconEntry, host_icon, host_icon_entry, search_host_icons,
};
use muxus_ui::icon::icon;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::display::divider;
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::tooltip::bounds_probe;
use muxus_ui::widgets::typography::{VariantExt, body2, caption, text, weight};
use muxus_ui::widgets::{Tooltip, menu};

use super::form::Form;
use crate::features::host_editor::widgets::shell::connection_kind_icon;

const CELL: f32 = 32.;
const CELL_GAP: f32 = 4.;
const COLUMNS: usize = 9;
const PADDING: f32 = 12.;
/// `maxHeight: 372` of the scrolling list.
const LIST_MAX_HEIGHT: f32 = 372.;
/// The button: `height: 30`, its icon at 17 and the arrow at 18.
const BUTTON_HEIGHT: f32 = 30.;
const BUTTON_ICON: f32 = 17.;
const BUTTON_ARROW: f32 = 18.;
/// A cell's icon, and the check of the chosen "Default".
const CELL_ICON: f32 = 18.;
const CHECK_ICON: f32 = 16.;
/// A section's heading: `fontSize: 10.5`, `lineHeight: '18px'`, `letterSpacing: 0.65`.
const HEADING_SIZE: f32 = 10.5;
const HEADING_LINE: f32 = 18.;
const HEADING_TRACKING: f32 = 0.65;

/// The icon of a connection kind, which "Default" stands for (`hostIcon(undefined, kind)`).
pub fn kind_icon(kind: SavedHostKind) -> &'static str {
    connection_kind_icon(kind)
}

/// Where the cells of the open picker are drawn, as (row, column): the Default row when it
/// is listed, then each section's icons nine to a row.
fn cell_places(show_default: bool, sections: &[usize]) -> Vec<(usize, usize)> {
    let mut places = Vec::new();
    let mut row = 0;
    if show_default {
        places.push((row, 0));
        row += 1;
    }
    for count in sections {
        for index in 0..*count {
            places.push((row + index / COLUMNS, index % COLUMNS));
        }
        row += count.div_ceil(COLUMNS);
    }
    places
}

/// The cell an arrow key moves to from the one that has the keyboard (`moveFocus`); none
/// when there is nowhere to go.
fn step(places: &[(usize, usize)], from: Option<usize>, key: &str) -> Option<usize> {
    let last = places.len().checked_sub(1)?;
    let Some(index) = from.filter(|index| *index <= last) else {
        return Some(0);
    };
    match key {
        "home" => Some(0),
        "end" => Some(last),
        "left" => Some(index.saturating_sub(1)),
        "right" => Some((index + 1).min(last)),
        "down" | "up" => {
            let (row, column) = places[index];
            let down = key == "down";
            let beyond = places
                .iter()
                .enumerate()
                .filter(|(_, (other, _))| if down { *other > row } else { *other < row });
            let target = if down {
                beyond.clone().map(|(_, (other, _))| *other).min()
            } else {
                beyond.clone().map(|(_, (other, _))| *other).max()
            }?;
            beyond
                .filter(|(_, (other, _))| *other == target)
                .min_by_key(|(_, (_, other))| other.abs_diff(column))
                .map(|(index, _)| index)
        }
        _ => None,
    }
}

/// The label over the control, as the color swatches have it.
fn label_line(theme: &Theme, label: &str) -> impl IntoElement {
    div().mb(Theme::spacing(1.)).child(text(
        label.to_owned(),
        body2().weight(weight::SEMIBOLD),
        theme.palette.text.primary,
    ))
}

/// Taking an icon (`None`: the default): the picker closes and the form has the focus again.
type Choose<V> = Rc<dyn Fn(&mut V, Option<String>, &mut Window, &mut Context<V>)>;

/// The picker: its label, the button and, while open, the popover.
///
/// `key` names its open state among the form's menus and its search field among the form's
/// inputs; `kind_icon` is the icon "Default" shows ([`kind_icon`]), `color` the host's
/// color, which tints its icon everywhere else too, and `mixed` says that several hosts
/// have different icons: nothing is chosen then, not even the default.
#[allow(clippy::too_many_arguments)]
pub fn host_icon_picker<V: Form>(
    view: &mut V,
    key: &'static str,
    label: &str,
    value: Option<&str>,
    kind_icon: &'static str,
    color: Option<&str>,
    mixed: bool,
    window: &mut Window,
    cx: &mut Context<V>,
    on_change: impl Fn(&mut V, Option<String>, &mut Context<V>) + 'static,
) -> AnyElement {
    let theme = *cx.theme();
    let p = theme.palette;
    let anchor = view.menus().anchor(key);
    let open = view.menus().is_open(key);
    let search_key = SharedString::from(format!("{key}-search"));
    let search = view.inputs().get(
        search_key.clone(),
        window,
        cx,
        String::new,
        |this: &mut V, _, cx| {
            this.menus().highlighted = None;
            cx.notify();
            None
        },
    );
    let entry = if mixed { None } else { host_icon_entry(value) };
    let tint = color.and_then(try_hex);

    let entity = cx.entity().downgrade();
    let toggle_search = search.clone();
    let mut button = div()
        .id(SharedString::from(format!("{key}-button")))
        .relative()
        .h(px(BUTTON_HEIGHT))
        .pl(Theme::spacing(1.))
        .pr(Theme::spacing(0.5))
        .flex()
        .flex_none()
        .items_center()
        .gap(Theme::spacing(0.75))
        .rounded(px(theme.radius))
        .border_1()
        .border_color(if open { p.primary.main } else { p.divider })
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            let _ = entity.update(cx, |this, cx| {
                this.menus().toggle(key);
                if this.menus().is_open(key) {
                    toggle_search.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                        state.focus(window, cx);
                    });
                }
                cx.notify();
            });
        });
    if !open {
        button = button.hover(|style| style.border_color(p.text.secondary));
    }
    if !mixed {
        button = button.child(host_icon(
            entry.map(|entry| entry.id),
            kind_icon,
            BUTTON_ICON,
            tint.unwrap_or(p.text.secondary),
        ));
    }
    button = button
        .child(
            text(
                if mixed {
                    "Mixed"
                } else {
                    entry.map_or("Default", |entry| entry.label)
                },
                body2(),
                if mixed {
                    p.text.secondary
                } else {
                    p.text.primary
                },
            )
            .no_truncate(),
        )
        .child(icon("ExpandMore", BUTTON_ARROW, p.text.secondary))
        .child(bounds_probe(&anchor));

    let mut root = div()
        .flex()
        .flex_col()
        .items_start()
        .child(label_line(&theme, label))
        .child(button);

    if open && let Some(bounds) = anchor.get() {
        let query = search.read(cx).value().to_string();
        let trimmed = query.trim().to_owned();
        let searching = !trimmed.is_empty();
        let matches = search_host_icons(&query);
        let show_default = !searching || "default".contains(&trimmed.to_lowercase());
        let sections: Vec<(&'static str, Vec<&'static HostIconEntry>)> = HOST_ICON_SECTIONS
            .iter()
            .map(|(section, _, label)| {
                (
                    *label,
                    matches
                        .iter()
                        .copied()
                        .filter(|icon| icon.section == *section)
                        .collect::<Vec<_>>(),
                )
            })
            .filter(|(_, icons)| !icons.is_empty())
            .collect();
        // The cells in the order they are drawn; `None` is "Default".
        let cells: Vec<Option<&'static str>> = show_default
            .then_some(None)
            .into_iter()
            .chain(
                sections
                    .iter()
                    .flat_map(|(_, icons)| icons.iter().map(|icon| Some(icon.id))),
            )
            .collect();
        let places = cell_places(
            show_default,
            &sections
                .iter()
                .map(|(_, icons)| icons.len())
                .collect::<Vec<_>>(),
        );
        let highlighted = view
            .menus()
            .highlighted
            .filter(|index| *index < cells.len());
        let first_match = matches.first().map(|icon| icon.id);

        let on_change = Rc::new(on_change);
        let choose: Choose<V> = Rc::new(move |this, icon, window, cx| {
            this.menus().close();
            on_change(this, icon, cx);
            this.refocus(window, cx);
            cx.notify();
        });

        let mut list = div()
            .id(SharedString::from(format!("{key}-list")))
            .max_h(px(LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .px(px(PADDING))
            .pt(Theme::spacing(0.75))
            .pb(Theme::spacing(1.25));
        let mut index = 0;
        if show_default {
            let selected = !mixed && entry.is_none();
            let (entity, choose) = (cx.entity().downgrade(), choose.clone());
            let mut default_row = div()
                .id(SharedString::from(format!("{key}-default")))
                .w_full()
                .h(px(CELL))
                .mt(Theme::spacing(0.5))
                .px(px(7.))
                .flex()
                .items_center()
                .gap(Theme::spacing(1.))
                .rounded(px(theme.radius))
                .border_1()
                .border_color(if selected {
                    p.primary.main
                } else {
                    Hsla::transparent_black()
                })
                .cursor_pointer()
                .hover(|style| style.bg(p.action.hover))
                .on_click(move |_, window, cx| {
                    let _ = entity.update(cx, |this, cx| choose(this, None, window, cx));
                })
                .child(icon(kind_icon, CELL_ICON, p.text.secondary))
                .child(text("Default", body2(), p.text.primary).no_truncate())
                .child(div().flex_1())
                .child(
                    text("follows the connection type", caption(), p.text.secondary).no_truncate(),
                );
            if highlighted == Some(index) {
                default_row = default_row.bg(p.action.hover);
            }
            if selected {
                default_row = default_row.child(icon("Check", CHECK_ICON, p.primary.main));
            }
            list = list.child(default_row);
            index += 1;
        }
        for (heading, icons) in &sections {
            let mut grid = div().flex().flex_wrap().gap(px(CELL_GAP));
            for icon_entry in icons {
                let selected = entry.is_some_and(|entry| entry.id == icon_entry.id);
                let lit = highlighted == Some(index);
                let ink = if selected {
                    tint.unwrap_or(p.primary.main)
                } else {
                    p.text.secondary
                };
                let hover_ink = tint.unwrap_or(p.text.primary);
                let group = SharedString::from(format!("{key}-cell-{}", icon_entry.id));
                let (entity, choose) = (cx.entity().downgrade(), choose.clone());
                let id = icon_entry.id;
                let mut cell = div()
                    .id(group.clone())
                    .group(group.clone())
                    .size(px(CELL))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme.radius))
                    .border_1()
                    .border_color(if selected {
                        p.primary.main
                    } else {
                        Hsla::transparent_black()
                    })
                    .cursor_pointer()
                    .hover(|style| style.bg(p.action.hover))
                    .tooltip(Tooltip::text(icon_entry.label))
                    .on_click(move |_, window, cx| {
                        let _ = entity
                            .update(cx, |this, cx| choose(this, Some(id.to_owned()), window, cx));
                    })
                    .child(
                        host_icon(
                            Some(icon_entry.id),
                            kind_icon,
                            CELL_ICON,
                            if lit { hover_ink } else { ink },
                        )
                        .group_hover(group, move |style| style.text_color(hover_ink)),
                    );
                if lit {
                    cell = cell.bg(p.action.hover);
                }
                grid = grid.child(cell);
                index += 1;
            }
            list = list
                .child(
                    div()
                        .mt(Theme::spacing(1.25))
                        .mb(Theme::spacing(0.5))
                        .child(text(
                            heading.to_uppercase(),
                            body2()
                                .size(HEADING_SIZE)
                                .line_height(HEADING_LINE)
                                .tracking(HEADING_TRACKING),
                            p.text.secondary,
                        )),
                )
                .child(grid);
        }
        if matches.is_empty() && !show_default {
            list = list.child(
                div()
                    .py(Theme::spacing(3.))
                    .flex()
                    .justify_center()
                    .child(text(
                        format!("No icon matches “{trimmed}”."),
                        body2(),
                        p.text.secondary,
                    )),
            );
        }

        let key_choose = choose.clone();
        let paper = menu::popover_paper(&theme)
            .w(px(COLUMNS as f32 * CELL
                + (COLUMNS as f32 - 1.) * CELL_GAP
                + 2. * PADDING))
            .overflow_hidden()
            .capture_key_down(
                cx.listener(move |this: &mut V, event: &KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    match key {
                        "enter" => {
                            // The form around the picker must not take this Enter as its submit.
                            cx.stop_propagation();
                            let picked = match highlighted {
                                Some(index) => cells.get(index).copied(),
                                None => first_match.filter(|_| searching).map(Some),
                            };
                            if let Some(picked) = picked {
                                key_choose(this, picked.map(str::to_owned), window, cx);
                            }
                        }
                        "escape" => {
                            cx.stop_propagation();
                            this.menus().close();
                            this.refocus(window, cx);
                            cx.notify();
                        }
                        // From the search field the down arrow goes to the first cell; the
                        // other keys are the field's own until a cell has the keyboard.
                        "down" | "up" | "left" | "right" | "home" | "end"
                            if key == "down" || highlighted.is_some() =>
                        {
                            cx.stop_propagation();
                            if let Some(next) = step(&places, highlighted, key) {
                                this.menus().highlighted = Some(next);
                                cx.notify();
                            }
                        }
                        _ => {}
                    }
                }),
            )
            .child(
                div().p(px(PADDING)).pb(Theme::spacing(1.)).child(
                    FormField::input(SharedString::from(format!("{key}-search-field")), &search)
                        .placeholder("Search icons")
                        .start(icon("Search", 20., p.text.secondary)),
                ),
            )
            .child(divider(&theme))
            .child(list);
        let close = cx.entity().downgrade();
        root = root.child(menu::popup(
            point(
                bounds.origin.x,
                bounds.origin.y + bounds.size.height + Theme::spacing(0.75),
            ),
            move |window, cx| {
                let _ = close.update(cx, |this, cx| {
                    this.menus().close();
                    this.refocus(window, cx);
                    cx.notify();
                });
            },
            paper,
        ));
    }
    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_stands_for_the_icon_of_the_connection_kind() {
        assert_eq!(kind_icon(SavedHostKind::Ssh), "DnsOutlined");
        assert_eq!(kind_icon(SavedHostKind::Serial), "UsbOutlined");
        assert_eq!(kind_icon(SavedHostKind::Web), "PublicOutlined");
    }

    #[test]
    fn the_arrow_keys_walk_the_cells_by_where_they_are_drawn() {
        // Default, a section of eleven icons (9 + 2) and one of three.
        let places = cell_places(true, &[11, 3]);
        assert_eq!(places.len(), 15);
        assert_eq!(places[0], (0, 0));
        assert_eq!(places[1], (1, 0));
        assert_eq!(places[10], (2, 0));
        assert_eq!(places[12], (3, 0));
        // Nothing has the keyboard yet: the first cell takes it.
        assert_eq!(step(&places, None, "down"), Some(0));
        assert_eq!(step(&places, Some(0), "down"), Some(1));
        assert_eq!(step(&places, Some(0), "up"), None);
        assert_eq!(step(&places, Some(0), "left"), Some(0));
        assert_eq!(step(&places, Some(14), "right"), Some(14));
        assert_eq!(step(&places, Some(3), "home"), Some(0));
        assert_eq!(step(&places, Some(3), "end"), Some(14));
        // Down from the ninth column lands on the nearest cell of the shorter row below.
        assert_eq!(step(&places, Some(9), "down"), Some(11));
        assert_eq!(step(&places, Some(11), "down"), Some(13));
        assert_eq!(step(&places, Some(13), "up"), Some(11));
        assert_eq!(step(&places, Some(1), "up"), Some(0));
        assert_eq!(step(&places, Some(14), "down"), None);
        assert_eq!(step(&[], None, "down"), None);
    }
}
