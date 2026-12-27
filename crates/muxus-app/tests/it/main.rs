//! The integration tests of `muxus-app`, as one test binary: each file in this directory is a
//! module of it, named as the test file it used to be. One binary links the crate and its
//! dependencies once, not once per file.
//!
//! A new file needs its `mod` line here (a file put into `tests/` itself would be a binary of
//! its own again). All modules share one process and its threads: a test that changes
//! process-wide state (environment, working directory, a global of the crate) has to hold a
//! lock that every other test of that state holds too.
//!
//! One module's tests: `cargo test -p muxus-app --test it ui_editor::`.

mod desktop_windows;
mod host_monitor;
mod host_stats_pane;
mod support;
mod ui_audio_player;
mod ui_command_buttons;
mod ui_compare;
mod ui_editor;
mod ui_environments;
mod ui_forwarding;
mod ui_host_monitor;
mod ui_host_monitor_controls;
mod ui_password_managers;
mod ui_pdf_reader;
mod ui_previews;
mod ui_rex;
mod ui_scripts;
mod ui_settings_window;
mod ui_sftp;
mod ui_sftp_window;
mod ui_shared_sessions;
mod ui_source_control;
mod ui_video_player;
mod workspace_persistence;
mod wsl_hosts;
