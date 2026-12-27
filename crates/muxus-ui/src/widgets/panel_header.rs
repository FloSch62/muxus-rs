//! `components/sidebar/PanelHeader.tsx`: the top of a panel of the sidebar. Every panel
//! starts with the same row: as tall as a pane's tab strip, the icon and the name of the
//! panel, then its buttons. They line up across panels because the row is one thing here.

use gpui_kit::{
    AnyElement, App, ClickEvent, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, div,
};

use crate::icon::icon;
use crate::label::label;
use crate::theme::{ActiveTheme, layout};
use crate::widgets::button::IconButton;
use crate::zoom::px;

/// The header's icon, and the icons of its buttons (`fontSize: 18`).
pub const ICON_SIZE: f32 = 18.;
/// Around the icon of a header's button (`p: '5px'`).
pub const BUTTON_PADDING: f32 = 5.;

/// `PanelHeader`: icon, title, an optional caption and the panel's buttons.
#[derive(IntoElement)]
pub struct PanelHeader {
    icon: SharedString,
    title: SharedString,
    caption: Option<SharedString>,
    actions: Vec<AnyElement>,
}

impl PanelHeader {
    pub fn new(icon: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            icon: icon.into(),
            title: title.into(),
            caption: None,
            actions: Vec::new(),
        }
    }

    /// Quiet words after the title (a count, the host a panel is narrowed to).
    pub fn caption(mut self, caption: impl Into<SharedString>) -> Self {
        self.caption = Some(caption.into());
        self
    }

    /// One more button at the header's end ([`panel_header_button`]).
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for PanelHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(layout::TAB_STRIP_HEIGHT))
            .pl(px(12.))
            .pr(px(6.))
            .gap(px(2.))
            .border_b_1()
            .border_color(p.divider)
            .child(div().flex().flex_none().mr(px(6.)).child(icon(
                &self.icon,
                ICON_SIZE,
                p.primary.main,
            )))
            .child(
                label(self.title)
                    .variant(theme.typography.subtitle2)
                    .color(p.text.primary)
                    .grow(),
            )
            .children(self.caption.map(|caption| {
                div().flex_none().mx(px(4.)).child(
                    label(caption)
                        .variant(theme.typography.caption)
                        .color(p.text.secondary),
                )
            }))
            .children(self.actions)
    }
}

/// A button of a panel's header: the header's icon size in 5px of padding.
pub fn panel_header_button(
    id: impl Into<gpui_kit::ElementId>,
    icon: impl Into<SharedString>,
) -> IconButton {
    IconButton::new(id, icon)
        .icon_size(ICON_SIZE)
        .padding(BUTTON_PADDING)
}

/// What the fill button of a panel says: where a click leads.
pub fn panel_fill_label(full: bool) -> &'static str {
    if full {
        "Back to the sidebar (Esc)"
    } else {
        "Fill the window"
    }
}

/// `PanelFillButton`: lets the panel take the whole window beside the rail, and gives the
/// room back.
pub fn panel_fill_button(
    full: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> IconButton {
    panel_header_button(
        "panel-fill",
        if full {
            "CloseFullscreen"
        } else {
            "OpenInFull"
        },
    )
    .tooltip(panel_fill_label(full))
    .on_click(on_click)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fill_button_says_where_it_leads() {
        assert_eq!(panel_fill_label(false), "Fill the window");
        assert_eq!(panel_fill_label(true), "Back to the sidebar (Esc)");
    }
}
