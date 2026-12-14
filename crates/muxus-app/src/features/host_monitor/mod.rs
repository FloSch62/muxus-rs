//! The host monitor tab (`HostMonitorViewImpl.tsx`).
//!
//! A window registers its monitor's view with [`HostMonitorViews`]; the tab's body is a slot
//! that draws whatever view its window registered, so the pane drawing the tab needs no more
//! than the tab itself. A window without one (the demo, or a frame before the view exists)
//! shows a blank sheet with the tab's title.

pub mod columns;
pub mod dial;
pub mod keep;
pub mod rows;
pub mod stream;
pub mod view;

use std::collections::HashMap;

// The `IntoElement` derive names its paths `gpui::`.
use muxus_ui::gpui_kit::gpui;
use muxus_ui::gpui_kit::{
    AnyElement, App, Entity, Global, IntoElement, ParentElement, RenderOnce, SharedString, Styled,
    Window, WindowId, div,
};
use muxus_ui::label::label;
use muxus_ui::theme::ActiveTheme;

use view::HostMonitorView;

/// Each window's monitor view.
#[derive(Default)]
pub struct HostMonitorViews(HashMap<WindowId, Entity<HostMonitorView>>);

impl Global for HostMonitorViews {}

impl HostMonitorViews {
    pub fn get(cx: &App, window: WindowId) -> Option<Entity<HostMonitorView>> {
        cx.try_global::<Self>()
            .and_then(|views| views.0.get(&window).cloned())
    }

    pub fn insert(cx: &mut App, window: WindowId, view: Entity<HostMonitorView>) {
        cx.default_global::<Self>().0.insert(window, view);
    }

    /// Forget a window's view; dropping it ends its readings and connections.
    pub fn remove(cx: &mut App, window: WindowId) -> Option<Entity<HostMonitorView>> {
        if cx
            .try_global::<Self>()
            .is_some_and(|views| views.0.contains_key(&window))
        {
            return cx.global_mut::<Self>().0.remove(&window);
        }
        None
    }
}

/// The contents of a host monitor tab titled `title`.
pub fn render(title: &str, _theme: &muxus_ui::theme::Theme) -> AnyElement {
    MonitorSlot {
        title: title.to_owned().into(),
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct MonitorSlot {
    title: SharedString,
}

impl RenderOnce for MonitorSlot {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(view) = HostMonitorViews::get(cx, window.window_handle().window_id()) {
            return div().size_full().child(view).into_any_element();
        }
        let theme = cx.theme();
        let h6 = theme.typography.h6;
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                label(self.title)
                    .size(h6.size)
                    .line_height(h6.line_height)
                    .color(theme.palette.text.secondary),
            )
            .into_any_element()
    }
}
