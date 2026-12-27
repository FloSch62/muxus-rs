//! The integration tests of `muxus-store`, as one test binary: each file in this directory is a
//! module of it, named as the test file it used to be. One binary links the crate and its
//! dependencies once, not once per file.
//!
//! A new file needs its `mod` line here (a file put into `tests/` itself would be a binary of
//! its own again). All modules share one process and its threads: a test that changes
//! process-wide state (environment, working directory, a global of the crate) has to hold a
//! lock that every other test of that state holds too.
//!
//! One module's tests: `cargo test -p muxus-store --test it db_repositories::`.

mod db_repositories;
mod db_schema;
mod db_ts_fixture;
mod history;
mod history_interop;
mod prefs_command_buttons;
mod prefs_highlighting;
mod prefs_migration;
mod prefs_persistence;
mod prefs_schemes_windows;
mod vault;
