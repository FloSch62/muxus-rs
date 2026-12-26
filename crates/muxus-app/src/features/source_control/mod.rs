//! Source control: the Git repositories of the folders a session is in, with their changes,
//! stashes and commits (`client/src/source-control.ts` and the `SourceControl*` components).

pub mod activity;
pub mod hosts;
pub mod hub;
pub mod model;

#[cfg(test)]
mod tests;
