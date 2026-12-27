//! The small parts of the hosts tab's bar and list
//! (`components/hosts/HostListControls.tsx` at v0.18.0, and the box that selects a row
//! of `HostTable.tsx`): the filter of a kind, the two layouts, a folder's heading, and
//! what an empty folder holds.

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    Div, ElementId, Hsla, InteractiveElement, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::Tooltip;

use super::layout::Rect;

/// Put a part of the list where the layout says it is.
pub(super) fn place<E: Styled>(element: E, rect: &Rect) -> E {
    element
        .absolute()
        .left(px(rect.left))
        .top(px(rect.top))
        .w(px(rect.width))
        .h(px(rect.height))
}

/// `KindChip`: a kind of host and how many there are of it; pressed while the list
/// shows only that kind. `hot`: the pointer is over it. `keyed`: the keyboard reached it
/// (`'&.Mui-focusVisible': { outline: 2, outlineColor: 'primary.main', outlineOffset: 1 }`).
///
/// The client's chip is a `button` whose sx names no font family, so a browser draws it
/// in its own font for controls, whichever that is on the computer. Here it is in the
/// app's font, like everything around it.
pub(super) fn kind_filter(
    id: ElementId,
    text: &'static str,
    count: usize,
    checked: bool,
    hot: bool,
    keyed: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let p = theme.palette;
    let ink = if checked || hot {
        p.text.primary
    } else {
        p.text.secondary
    };
    let words = |text: SharedString, ink: Hsla| {
        label(text)
            .size(12.)
            .weight(500.)
            .tracking(-0.1)
            .line_height(18.)
            .color(ink)
            .no_truncate()
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(24.))
        .px(px(9.))
        .gap(px(5.))
        .rounded(px(12.))
        .border_1()
        .border_color(p.divider)
        .cursor_pointer()
        .when(checked, |el| el.bg(p.action.selected))
        .child(words(text.into(), ink))
        .child(words(count.to_string().into(), p.text.secondary).tabular_nums())
        .when(keyed, |el| {
            // A pixel off the chip's border, which the place of this child starts inside.
            el.relative().child(
                div()
                    .absolute()
                    .top(px(-4.))
                    .left(px(-4.))
                    .right(px(-4.))
                    .bottom(px(-4.))
                    .rounded(px(15.))
                    .border_2()
                    .border_color(p.primary.main),
            )
        })
}

/// `LayoutToggle`: one of the two ways the hosts are laid out.
pub(super) fn layout_toggle(
    id: ElementId,
    glyph: &'static str,
    text: &'static str,
    checked: bool,
    hot: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let p = theme.palette;
    let ink = if checked || hot {
        p.text.primary
    } else {
        p.text.secondary
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(30.))
        .h(px(26.))
        .cursor_pointer()
        .when(checked, |el| el.bg(p.action.selected))
        .child(icon(glyph, 16., ink))
        .tooltip(Tooltip::text(text))
}

/// What a heading shows.
pub(super) struct HeadingLook {
    pub glyph: &'static str,
    /// The folder's colour, where it has one.
    pub color: Option<Hsla>,
    pub label: SharedString,
    pub count: Option<usize>,
    pub tooltip: Option<SharedString>,
    /// Dragged hosts are over this folder and would be filed in it.
    pub accepting: bool,
    pub table: bool,
}

/// `Heading`: what heads a group of the list: an icon, a name, and how many it shows.
pub(super) fn heading(
    id: ElementId,
    look: HeadingLook,
    rect: Rect,
    theme: &Theme,
) -> Stateful<Div> {
    let p = theme.palette;
    let mut heading = place(div().id(id), &rect)
        .flex()
        .items_center()
        .gap(px(7.))
        .px(px(if look.table { 10. } else { 2. }))
        .when(look.accepting, |el| el.bg(alpha(p.primary.main, 0.12)));
    heading = if look.table {
        heading.border_b_1().border_color(p.divider)
    } else {
        heading.rounded(px(6.))
    };
    heading = heading
        .child(div().flex_none().child(icon(
            look.glyph,
            16.,
            look.color.unwrap_or(p.text.secondary),
        )))
        .child(
            div().flex_initial().min_w_0().child(
                label(look.label)
                    .size(13.)
                    .weight(550.)
                    .tracking(-0.1)
                    .line_height(19.5)
                    .color(p.sidebar_ink),
            ),
        );
    if let Some(count) = look.count {
        heading = heading.child(
            div().flex_none().child(
                label(count.to_string())
                    .size(11.)
                    .line_height(16.5)
                    .color(p.text.secondary)
                    .tabular_nums()
                    .no_truncate(),
            ),
        );
    }
    // Folders say it all themselves, and there can be hundreds of them.
    match look.tooltip {
        Some(tooltip) => heading
            .tooltip(Tooltip::text(tooltip))
            .tooltip_show_delay(std::time::Duration::from_millis(600)),
        None => heading,
    }
}

/// `EmptyFolder` while nothing is dragged: a way to add a host to the folder.
pub(super) fn empty_folder_add(
    id: ElementId,
    rect: Rect,
    hot: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let p = theme.palette;
    let ink = if hot {
        p.text.primary
    } else {
        p.text.secondary
    };
    div()
        .id(id)
        .absolute()
        .left(px(rect.left))
        .top(px(rect.top))
        .h(px(rect.height))
        .flex()
        .items_center()
        .px(px(8.))
        .gap(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(hot, |el| el.bg(p.action.hover))
        .child(icon("Add", 15., ink))
        .child(
            label("Add host…")
                .size(12.)
                .line_height(18.)
                .color(ink)
                .no_truncate(),
        )
}

/// `EmptyFolder` while hosts are in the air: where to drop them.
pub(super) fn drop_here(rect: Rect, accepting: bool, theme: &Theme) -> Div {
    let p = theme.palette;
    let ink = if accepting {
        p.primary.main
    } else {
        p.text.secondary
    };
    place(div(), &rect)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .border_1()
        .border_dashed()
        .border_color(if accepting { p.primary.main } else { p.divider })
        .when(accepting, |el| el.bg(alpha(p.primary.main, 0.08)))
        .child(
            label("Drop here")
                .size(12.)
                .line_height(18.)
                .color(ink)
                .no_truncate(),
        )
}

/// The box that selects a row of the table, or every host shown (`Checkbox` of
/// `HostTable.tsx`). `partial`: some but not all are selected.
pub(super) fn select_mark(
    id: ElementId,
    checked: bool,
    partial: bool,
    theme: &Theme,
) -> Stateful<Div> {
    let p = theme.palette;
    let filled = checked || partial;
    let mut mark = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(16.))
        .rounded(px(4.))
        .border(px(1.5))
        .border_color(if filled {
            p.primary.main
        } else {
            p.text.disabled
        })
        .cursor_pointer()
        .when(filled, |el| el.bg(p.primary.main));
    if checked {
        mark = mark.child(icon("Check", 13., p.primary.contrast_text));
    } else if partial {
        mark = mark.child(
            div()
                .w(px(8.))
                .h(px(2.))
                .rounded(px(1.))
                .bg(p.primary.contrast_text),
        );
    }
    mark
}
