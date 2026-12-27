//! Source control: the Git repositories of the folders a session is in, with their changes,
//! stashes and commits (`client/src/source-control.ts` and the `SourceControl*` components).

pub mod activity;
pub mod app_locale;
pub mod commit_box;
pub mod diff_view;
pub mod hosts;
pub mod hub;
pub mod menus;
pub mod model;
pub mod panel;
pub mod relative_time;
pub mod repository;
pub mod rows;

#[cfg(test)]
mod tests;

/// What the app does once for source control, before its first window: the editors learn to
/// show a comparison as a tab.
pub fn init(backend: muxus_session::Backend, cx: &mut muxus_ui::gpui_kit::App) {
    diff_view::register_diff_tabs(backend, cx);
}
