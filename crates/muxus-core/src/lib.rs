//! Shared types, protocol and pure helpers (port of shared/src).
//!
//! Every type here serializes to exactly the JSON the TypeScript build reads
//! and writes (camelCase fields, absent optionals left out, the same enum
//! tags), because that JSON is stored in SQLite and preference files both
//! builds share.

// The enums here mirror JSON unions variant for variant; boxing the large
// variants would only add indirection to short-lived messages.
#![allow(clippy::large_enum_variant)]

pub mod anti_idle;
pub mod api;
pub mod appimage_env;
pub mod collate;
pub mod connection_links;
pub mod environments;
pub mod folder_paths;
pub mod framebuffer;
pub mod gateways;
pub mod gnmi_path;
pub mod host_monitor;
pub mod input_modes;
pub mod js;
pub mod local_files;
pub mod management;
pub mod paste_pacing;
pub mod paste_prompt;
pub mod platform;
pub mod preferences;
pub mod protocol;
pub mod rex;
pub mod session_log_file;
pub mod session_transcript;
pub mod shell_integration;
pub mod source_control;
pub mod sr_language;
pub mod stream;
pub mod text_decoding;
pub mod tmux;
pub mod update_version;
pub mod validate;
pub mod web_pages;
pub mod wsl;
