//! The Windows and macOS code of crates that build C, compiled on its own so
//! `cargo clippy --target x86_64-pc-windows-gnu` / `x86_64-apple-darwin` reaches it from Linux
//! (`hack/cross-check.sh`). Each module is the crate's own file; the few items they reach
//! through `super::` and `crate::` have stand-ins here, which is why every module sits at the
//! root.
#![allow(dead_code)]

/// `muxus_store::vault::key_store`: the OS credential store (Keychain, Credential Manager).
#[path = "../../../crates/muxus-store/src/vault/key_store.rs"]
pub mod key_store;

/// `muxus_store::vault::crypto`, for `key_store`.
pub mod crypto {
    pub const KEY_BYTES: usize = 32;
}

/// `muxus_store::ids`, for `key_store`'s tests.
pub mod ids {
    pub fn random_bytes(bytes: &mut [u8]) {
        bytes.fill(7);
    }
}

/// `muxus_ssh::agent_pipe`: the named pipe of an ssh-agent on Windows, however it is written.
#[path = "../../../crates/muxus-ssh/src/agent_pipe.rs"]
pub mod agent_pipe;

/// `muxus_store::history::disk`: free space of the history root (`GetDiskFreeSpaceExW`).
#[path = "../../../crates/muxus-store/src/history/disk.rs"]
pub mod disk;

/// `muxus_app::features::desktop::events`, which `single_instance` delivers.
#[path = "../../../crates/muxus-app/src/features/desktop/events.rs"]
pub mod events;

/// `muxus_app::features::desktop::single_instance`: one instance per data folder (a named pipe
/// on Windows).
#[path = "../../../crates/muxus-app/src/features/desktop/single_instance.rs"]
pub mod single_instance;

/// `muxus_app::features::sftp::sound::sink`: where decoded sound goes, for `device`.
#[path = "../../../crates/muxus-app/src/features/sftp/sound/sink.rs"]
pub mod sink;

/// `muxus_app::features::sftp::sound::device`: the sound device of Windows and macOS (WASAPI
/// and Core Audio, through cpal).
#[cfg(any(windows, target_os = "macos"))]
#[path = "../../../crates/muxus-app/src/features/sftp/sound/device.rs"]
pub mod device;

/// `muxus_app::features::sftp::video`: the containers and decoders of video, which must build
/// without a C toolchain on all three systems.
#[path = "../../../crates/muxus-app/src/features/sftp/video.rs"]
pub mod video;

/// `muxus_app::features::desktop::launch`, named in `events`' documentation.
pub mod launch {
    pub fn plan_launch() {}
}

/// `muxus_session::stats::local`: the local host stats (the Windows reading, the macOS CPU time).
#[path = "../../../crates/muxus-session/src/stats/local.rs"]
pub mod local;

/// `muxus_session::stats`, for `local`: the script's time limit, its output and its parser.
#[cfg(unix)]
pub const SCRIPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(unix)]
pub async fn collect_output(
    _reader: impl tokio::io::AsyncRead + Unpin,
    _timeout: std::time::Duration,
) -> String {
    String::new()
}

#[cfg(unix)]
pub fn parse_host_stats(_output: &str) -> Option<muxus_core::api::HostStatsSample> {
    None
}

/// `muxus_session::diagnostics`: connection diagnostics (the Windows ping and agent pipe probes).
#[path = "../../../crates/muxus-session/src/diagnostics/mod.rs"]
pub mod diagnostics;

/// `muxus_session::updater::install`: the installer hand-off (detached on Windows).
#[path = "../../../crates/muxus-session/src/updater/install.rs"]
pub mod install;

/// `muxus_session::links`, for `install`.
pub mod links {
    use std::collections::HashMap;

    pub fn without_app_image_paths(env: &HashMap<String, String>) -> HashMap<String, String> {
        env.clone()
    }
}
