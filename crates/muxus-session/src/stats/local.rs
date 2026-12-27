//! Reading the machine local terminals run on: the part of a reading that differs by system.

use muxus_core::api::HostStatsSample;

#[cfg(unix)]
use super::{SCRIPT_TIMEOUT, collect_output, parse_host_stats};

/// Read the machine local terminals run on. Windows has no `sh`: everything comes from the
/// system (`muxus_os::machine`, Node's `os` module in TS). Elsewhere `script` runs locally,
/// and a reading without CPU time (macOS has no cumulative counters in the script) takes it
/// from the system too.
pub async fn read_local_host_stats(script: &str) -> HostStatsSample {
    #[cfg(windows)]
    {
        let _ = script;
        tokio::task::spawn_blocking(muxus_os::machine::windows_host_stats)
            .await
            .unwrap_or_default()
    }
    #[cfg(unix)]
    {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;
        let child = tokio::process::Command::new("sh")
            .arg("-s")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let mut sample = match child {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(script.as_bytes()).await;
                }
                let output = match child.stdout.take() {
                    Some(stdout) => collect_output(stdout, SCRIPT_TIMEOUT).await,
                    None => String::new(),
                };
                let _ = child.start_kill();
                parse_host_stats(&output).unwrap_or_default()
            }
            Err(_) => HostStatsSample::default(),
        };
        muxus_os::machine::fill_cpu_time(&mut sample);
        if sample.hostname.is_none() {
            sample.hostname = local_hostname();
        }
        sample
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = script;
        HostStatsSample::default()
    }
}

#[cfg(unix)]
fn local_hostname() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname NUL-terminates within it on success.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..end]).into_owned()).filter(|name| !name.is_empty())
}
