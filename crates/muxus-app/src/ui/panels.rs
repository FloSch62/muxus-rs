//! What the window keeps of the views other packages bring to the sidebar's panel and to
//! the tool panes: Workloads (`ui::environments`), Port forwarding (the forwarding part of
//! `ui::window_features`) and Source control (`ui::source_control`), and the title row
//! each of them opens with (`components/sidebar/PanelHeader.tsx`). The row is the window's
//! to draw: a view says what it is called and which buttons stand at the row's end.

use muxus_session::Backend;
use muxus_ui::gpui_kit::{AnyElement, IntoElement, ParentElement, SharedString, Styled, div};
use muxus_ui::widgets::PanelHeader;

use crate::ui::shell::AppShell;
use crate::ui::source_control::SourceControlMount;

/// The panels' state of one window.
#[derive(Default)]
pub struct WindowPanels {
    /// The SSH transports the window's tabs were on when it was last drawn
    /// (`liveConnectionsKey`); none before the first frame.
    pub(crate) connections: Option<String>,
    /// The Port forwarding view was in front when the window was last drawn.
    pub(crate) forwarding_front: bool,
    /// The tab that was in front when Workloads was last seen filling the window.
    pub(crate) filled_over: Option<String>,
    /// The hosts were read at least once: what follows them can be told so.
    pub(crate) catalog_loaded: bool,
    /// Source control: the window's hub and the sidebar's view of it.
    pub(crate) source_control: Option<SourceControlMount>,
    /// The changed files the rail counts on its Source control item.
    pub(crate) source_control_count: usize,
    /// A scene of the documentation has no backend of the app's; its panels are made on a
    /// sandbox the scene brings (`ui::panel_scenes`).
    pub(crate) scene_backend: Option<Backend>,
}

impl AppShell {
    /// The backend the panels' views are made on (`None` in a window without one).
    pub(crate) fn panels_backend(&self) -> Option<Backend> {
        self.data
            .backend()
            .or_else(|| self.panels.scene_backend.clone())
    }
}

/// `PanelHeader`: the title row a panel opens with, with the view's buttons at its end.
pub(crate) fn title_row(
    icon: &'static str,
    title: impl Into<SharedString>,
    actions: Vec<AnyElement>,
) -> PanelHeader {
    actions
        .into_iter()
        .fold(PanelHeader::new(icon, title), |header, action| {
            header.action(action)
        })
}

/// A view under its title row, filling what holds it (a panel of `layout/Sidebar.tsx`, or
/// a tool pane without a heading).
pub(crate) fn headed_panel(header: PanelHeader, view: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_w_0()
        .min_h_0()
        .child(header)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(view),
        )
        .into_any_element()
}
