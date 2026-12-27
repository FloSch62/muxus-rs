//! The tab stops of the Hosts panel that are no session's: the controls of the bar between
//! the search and the hosts, and the rows above the tree (`ListItemButton` in
//! `components/sidebar/SidebarPinnedRows.tsx`, the raw `ButtonBase`s of `HostViewBar.tsx`).
//! Tab reaches each in the order it is drawn, Enter and Space press it, and a press with
//! the pointer leaves the keys with it, as a button of the browser does.

use muxus_ui::gpui_kit::{
    ClickEvent, Context, Div, FocusHandle, InteractiveElement, Stateful, Styled, px,
};
use muxus_ui::theme::Theme;

use crate::ui::sidebar::SessionSidebar;

impl SessionSidebar {
    /// The tab stop called `name`, which is drawn in this frame.
    pub(crate) fn stop(&self, name: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.stops.stop(name.to_owned(), true, cx)
    }

    /// The name of the stop the keys are with.
    #[cfg(test)]
    pub(crate) fn stop_with_keys(&self, window: &muxus_ui::gpui_kit::Window) -> Option<String> {
        self.stops.focused(window).map(|name| name.to_string())
    }
}

/// How many clicks a press was, as `click_opens_row` counts them: none for the click that
/// Enter or Space make of a row (`event.detail` of the browser).
pub(crate) fn clicks_of(event: &ClickEvent) -> u32 {
    if event.is_keyboard() {
        0
    } else {
        event.click_count() as u32
    }
}

/// A row that is a tab stop: reached with the keyboard it shows `action.focus`, as a
/// `ListItemButton` does.
pub(crate) fn row_stop(row: Stateful<Div>, focus: &FocusHandle, theme: &Theme) -> Stateful<Div> {
    let focused = theme.palette.action.focus;
    row.track_focus(focus).focus_visible(move |s| s.bg(focused))
}

/// A control of the bar that is a tab stop
/// (`'&.Mui-focusVisible': { outline: 2, outlineColor: 'primary.main', outlineOffset: -2 }`).
/// GPUI draws no outline: the mark is a border inside the box, which the padding `pad`
/// beside the control's content gives way to.
pub(crate) fn bar_stop(
    control: Stateful<Div>,
    focus: &FocusHandle,
    pad: f32,
    theme: &Theme,
) -> Stateful<Div> {
    let main = theme.palette.primary.main;
    control
        .track_focus(focus)
        .focus_visible(move |s| s.border_2().border_color(main).px(px((pad - 2.).max(0.))))
}
