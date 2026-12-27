//! Window state: the tabs store and the pane tree behind it.

pub mod canvas_drop;
pub mod flow_geometry;
pub mod kept_actions;
pub mod kept_tabs;
pub mod new_pane;
pub mod pane_actions;
pub mod pane_canvas;
pub mod pane_surface;
pub mod paste_progress;
pub mod program_status;
pub mod rail_outline;
pub mod session_actions;
pub mod sidebar_rail;
pub mod tab_canvas;
pub mod tab_drag;
pub mod tab_focus;
pub mod tab_groups;
pub mod tab_menu;
pub mod tab_state;
pub mod tab_strip;
pub mod tab_titles;
pub mod tab_transfer;
pub mod tab_views;
pub mod tabs;
pub mod ui;
pub mod window_prefs;
pub mod workspace_layout;
pub mod workspace_snapshot;

#[cfg(test)]
mod tests;
