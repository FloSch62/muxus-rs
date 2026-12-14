//! `PanelHeader` (`components/sidebar/PanelHeader.tsx`): the title row a
//! sidebar panel opens with: what it shows, and its few actions. It is as tall
//! as a pane's tab strip and ends on the same hairline, so the line under it
//! carries on across the gap into the panes.

use crate::zoom::px;
use gpui_kit::{
    AnyElement, App, IntoElement, ParentElement, RenderOnce, SharedString, Styled, Window, div,
};

use crate::icon::icon;
use crate::label::label;
use crate::theme::{ActiveTheme, layout};
use crate::widgets::IconButton;

/// The panel's own icon, and the icons of the header's icon buttons.
pub const ICON_SIZE: f32 = 18.;
/// Padding of the header's icon buttons.
pub const ACTION_PADDING: f32 = 5.;
/// Height of a small single-line field in a sidebar panel: as dense as the rows under it.
pub const PANEL_FIELD_HEIGHT: f32 = 30.;

/// An icon button at the one size the header gives its actions, whatever they ask for.
pub fn header_action(button: IconButton) -> IconButton {
    button.icon_size(ICON_SIZE).padding(ACTION_PADDING)
}

enum Title {
    Text(SharedString),
    Element(AnyElement),
}

#[derive(IntoElement)]
pub struct PanelHeader {
    icon: SharedString,
    title: Title,
    caption: Option<SharedString>,
    children: Vec<AnyElement>,
}

impl PanelHeader {
    /// `icon` is the panel's own icon, as on its rail item.
    pub fn new(icon: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            icon: icon.into(),
            title: Title::Text(title.into()),
            caption: None,
            children: Vec::new(),
        }
    }

    /// A title that is more than a line of text (a host and a way back to all hosts).
    pub fn title_element(mut self, title: impl IntoElement) -> Self {
        self.title = Title::Element(title.into_any_element());
        self
    }

    /// Said quietly after the title, such as the protocol.
    pub fn caption(mut self, caption: impl Into<SharedString>) -> Self {
        self.caption = Some(caption.into());
        self
    }
}

impl ParentElement for PanelHeader {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for PanelHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        let subtitle2 = theme.typography.subtitle2;
        let caption = theme.typography.caption;
        let title = match self.title {
            Title::Text(text) => label(text)
                .variant(subtitle2)
                .color(p.text.primary)
                .into_any_element(),
            Title::Element(element) => element,
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(layout::TAB_STRIP_HEIGHT))
            // A tab's label sits under its 2px color stripe; the title sits level with it.
            .pt(px(2.))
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
            .child(div().flex_1().min_w_0().child(title))
            .children(self.caption.map(|text| {
                div().flex_none().mx(px(4.)).child(
                    label(text)
                        .variant(caption)
                        .color(p.text.secondary)
                        .no_truncate(),
                )
            }))
            .children(self.children)
    }
}
