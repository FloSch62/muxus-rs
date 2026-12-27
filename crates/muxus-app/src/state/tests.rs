//! The tests of the window model: one module for each file of `tests/unit/client` in Muxus
//! v0.18.0, under the name of that file.

mod fixtures;
mod open_several_hosts;
mod sidebar_rail_height;
mod sidebar_views;
mod tab_arrangement;
mod tab_group_splits;
mod tab_groups;
mod tab_panes;
mod tab_restoration;
mod tab_titles;
mod tab_transfer;
mod tab_views;
mod tabs;
mod web_open_in_browser;
mod web_page_tabs;
mod zz_layout_walk;

/// The tab colours the tests give a tab: the red and the blue of the tab colour menu.
const RED: &str = "#ef5350";
const BLUE: &str = "#42a5f5";
