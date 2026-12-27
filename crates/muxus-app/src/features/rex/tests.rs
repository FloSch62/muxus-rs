//! The cases of the client's unit tests for Rex sessions in the app, each under the name it has
//! there: one module per test file of `tests/unit/client`.

mod actions;
mod connections;
mod fixtures;
mod host_actions;
mod host_records;
mod hub;
mod lab;
mod launcher;
mod new_terminals;
mod open;
mod replies;
mod section;
mod session_flows;
mod session_tabs;
mod sessions;
mod tab_news;

/// The colors the hosts of the cases have.
const GREEN: &str = "#22c55e";
const BLUE: &str = "#3b82f6";
