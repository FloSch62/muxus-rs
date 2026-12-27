//! The integration tests of `muxus-session`, as one test binary: each file in this directory is a
//! module of it, named as the test file it used to be. One binary links the crate and its
//! dependencies once, not once per file.
//!
//! A new file needs its `mod` line here (a file put into `tests/` itself would be a binary of
//! its own again). All modules share one process and its threads: a test that changes
//! process-wide state (environment, working directory, a global of the crate) has to hold a
//! lock that every other test of that state holds too.
//!
//! One module's tests: `cargo test -p muxus-session --test it connection_diagnostics::`.

mod connection_diagnostics;
mod development_seed;
mod environments;
mod flood_throughput;
mod host_monitor;
mod host_stats;
mod host_stats_reader;
mod log_buffer;
mod login_sequence_editor;
mod login_sequence_matcher;
mod login_sequence_runner;
mod login_sequence_session;
mod logs_route;
mod password_managers;
mod paste_pacer;
mod rex_hosts;
mod rex_real;
mod rex_ssh;
mod rex_wsl;
mod routes;
mod scripts;
mod session_log_file;
mod session_recorder;
mod shared_sessions;
mod shared_sessions_portal;
mod source_control;
mod sr_language_models;
mod sr_language_os;
mod sr_language_process_memory;
mod sr_language_routes;
mod sr_language_service;
mod sr_language_support;
mod support;
mod system_openssh;
mod terminal_sessions;
mod tmux;
mod wsl;
