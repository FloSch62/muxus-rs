//! Source control: the Git repositories of the folders a session is in, with their changes,
//! stashes and commits (`client/src/source-control.ts` and the `SourceControl*` components).

pub mod activity;
pub mod commit_box;
pub mod diff_view;
pub mod hosts;
pub mod hub;
pub mod menus;
pub mod model;
pub mod palette;
pub mod panel;
pub mod repository;
pub mod rows;

#[cfg(test)]
mod tests;
