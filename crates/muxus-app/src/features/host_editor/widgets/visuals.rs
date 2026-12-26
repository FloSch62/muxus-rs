//! Host color swatches (`HostColorPicker.tsx`) and the color override input.

use std::rc::Rc;

use muxus_ui::color::hex;
use muxus_ui::gpui_kit::{
    AnyElement, App, BoxShadow, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::Tooltip;

use crate::features::host_editor::palette::COLOR_CHOICES;
use crate::hosts::organization::HOST_COLORS;
use muxus_ui::widgets::typography::VariantExt;
use muxus_ui::widgets::typography::weight;
use muxus_ui::widgets::typography::{body2, text};

pub type ColorHandler = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
/// Called with the color picked in a color input's choices.
pub type PickColor = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The swatches: "no color", then the ten host colors.
pub fn host_color_picker(
    theme: &Theme,
    id: &str,
    label: &str,
    value: Option<&str>,
    mixed: bool,
    size: f32,
    on_change: ColorHandler,
) -> AnyElement {
    let p = &theme.palette;
    let glyph = (size * 0.57).round();
    let no_color = !mixed && value.is_none();
    let mut row = div().flex().flex_wrap().gap(Theme::spacing(0.75));
    let handler = on_change.clone();
    row = row.child(
        div()
            .id(SharedString::from(format!("{id}-none")))
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(if no_color {
                p.text.secondary
            } else {
                p.divider
            })
            .cursor_pointer()
            .tooltip(Tooltip::text("No color"))
            .on_click(move |_, window, cx| handler(None, window, cx))
            .when_some(no_color.then_some(()), |d, ()| {
                d.child(icon("Check", glyph, p.text.secondary))
            }),
    );
    for (name, color) in HOST_COLORS {
        let selected = value.is_some_and(|v| v.eq_ignore_ascii_case(color));
        let fill = hex(color);
        let handler = on_change.clone();
        let mut swatch = div()
            .id(SharedString::from(format!("{id}-{name}")))
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(fill)
            .cursor_pointer()
            .tooltip(Tooltip::text(name))
            .on_click(move |_, window, cx| handler(Some(color.to_owned()), window, cx));
        if selected {
            swatch = swatch
                .shadow(vec![
                    BoxShadow {
                        color: fill,
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(4.),
                        inset: false,
                    },
                    BoxShadow {
                        color: p.background_paper,
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(2.),
                        inset: false,
                    },
                ])
                .child(icon("Check", glyph, theme.components.host_swatch_check));
        }
        row = row.child(swatch);
    }
    div()
        .flex()
        .flex_col()
        .child(div().mb(Theme::spacing(1.)).child(text(
            label.to_owned(),
            body2().weight(weight::SEMIBOLD),
            p.text.primary,
        )))
        .child(row)
        .into_any_element()
}

trait WhenSome: Sized {
    fn when_some<T>(self, value: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match value {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl<T: Styled> WhenSome for T {}

/// The `<input type="color">` box: a 34×30 frame showing the color.
pub fn color_box(
    theme: &Theme,
    id: impl Into<SharedString>,
    color: &str,
    width: f32,
    height: f32,
) -> muxus_ui::gpui_kit::Stateful<muxus_ui::gpui_kit::Div> {
    div()
        .id(muxus_ui::gpui_kit::ElementId::Name(id.into()))
        .w(px(width))
        .h(px(height))
        .p(Theme::spacing(0.25))
        .rounded(px(theme.radius * 0.75))
        .border_1()
        .border_color(theme.palette.divider)
        .cursor_pointer()
        .child(
            div()
                .size_full()
                .rounded(px(theme.radius * 0.25))
                .border_1()
                .border_color(theme.components.color_input_frame)
                .bg(muxus_ui::color::try_hex(color).unwrap_or(Hsla::transparent_black())),
        )
}

/// The color choices a color box opens.
pub fn color_choices(theme: &Theme, current: &str, on_pick: PickColor) -> impl IntoElement {
    let mut grid = div()
        .flex()
        .flex_wrap()
        .gap(Theme::spacing(0.75))
        .w(px(10. * 22. + 9. * 6.));
    for color in COLOR_CHOICES {
        let handler = on_pick.clone();
        let selected = current.eq_ignore_ascii_case(color);
        grid = grid.child(
            div()
                .id(SharedString::from(format!("choice-{color}")))
                .size(px(22.))
                .rounded(px(theme.radius * 0.5))
                .border_1()
                .border_color(if selected {
                    theme.palette.text.primary
                } else {
                    theme.palette.divider
                })
                .bg(hex(color))
                .cursor_pointer()
                .on_click(move |_, window, cx| handler(color.to_owned(), window, cx)),
        );
    }
    grid
}
