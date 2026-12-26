//! `components/PaneNotice.tsx`: what a pane says while it has nothing to
//! show, with what can be done about it beneath.

use crate::zoom::px;
use gpui_kit::{AnyElement, Div, ParentElement, SharedString, Styled, div};

use crate::label::paragraph;
use crate::theme::Theme;

/// The notice in the middle of its pane: `message` as centred body2 text in
/// the secondary ink, 24px from the pane's edges, and `action` (a button)
/// 12px under it.
pub fn pane_notice(
    theme: &Theme,
    message: impl Into<SharedString>,
    action: Option<AnyElement>,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.))
        .p(px(24.))
        .child(
            div().max_w_full().child(
                paragraph(message)
                    .variant(theme.typography.body2)
                    .color(theme.palette.text.secondary)
                    .center(),
            ),
        )
        .children(action)
}
