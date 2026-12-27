//! The integration tests of `muxus-ui`, as one test binary: each file in this directory is a
//! module of it, named as the test file it used to be. One binary links the crate and its
//! dependencies once, not once per file.
//!
//! A new file needs its `mod` line here (a file put into `tests/` itself would be a binary of
//! its own again). All modules share one process and its threads: a test that changes
//! process-wide state (environment, working directory, a global of the crate) has to hold a
//! lock that every other test of that state holds too.
//!
//! One module's tests: `cargo test -p muxus-ui --test it focus_order::`.

mod focus_order;
mod fonts;
mod keys_return;
mod less_motion;
mod menu_keyboard;
mod meter;
mod popup_layers;
mod reveal;
mod submenu;
mod tab_regions;
