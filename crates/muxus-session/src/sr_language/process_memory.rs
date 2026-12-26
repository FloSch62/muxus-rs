//! The memory a program on this computer holds (`server/src/sr-language/process-memory.ts`),
//! for the settings: SR OS models make srpls hold about half a gigabyte.

use std::sync::LazyLock;
use std::time::Duration;

use muxus_core::platform::Platform;
use regex::Regex;

static VM_RSS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"VmRSS:\s+([0-9]+)").expect("a valid pattern"));
static TASKLIST_ROW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^"[^"]*","[0-9]+","[^"]*","[0-9]+","([^"]*)""#).expect("a valid pattern")
});

/// The memory the program `pid` holds, in bytes, or `None` where it cannot be read.
pub async fn process_memory(pid: u32) -> Option<u64> {
    process_memory_on(pid, Platform::current()).await
}

/// [`process_memory`] the way `platform` tells it.
pub async fn process_memory_on(pid: u32, platform: Platform) -> Option<u64> {
    match platform {
        Platform::Linux => {
            let status = tokio::fs::read_to_string(format!("/proc/{pid}/status"))
                .await
                .ok()?;
            kibibytes(VM_RSS.captures(&status).map(|found| found[1].to_string()))
        }
        Platform::MacOs => kibibytes(
            output("ps", &["-o", "rss=", "-p", &pid.to_string()])
                .await
                .map(|listed| listed.trim().to_string()),
        ),
        Platform::Windows => {
            let filter = format!("PID eq {pid}");
            let listed = output("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"]).await?;
            tasklist_memory(&listed)
        }
        Platform::FreeBsd | Platform::Other => None,
    }
}

/// The memory column of `tasklist /FO CSV /NH`, as in
/// `"srpls.exe","4242","Console","1","432,104 K"`. Its digits are grouped the way the system's
/// language groups them; a process that is gone prints a sentence instead of a row.
pub fn tasklist_memory(listed: &str) -> Option<u64> {
    let column = TASKLIST_ROW.captures(listed)?.get(1)?.as_str();
    kibibytes(Some(
        column
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>(),
    ))
}

fn kibibytes(value: Option<String>) -> Option<u64> {
    let kib: u64 = value.filter(|value| !value.is_empty())?.parse().ok()?;
    (kib > 0).then(|| kib.saturating_mul(1024))
}

/// What a command prints, or `None` when it fails or takes more than five seconds.
async fn output(command: &str, args: &[&str]) -> Option<String> {
    let mut command = tokio::process::Command::new(command);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let finished = tokio::time::timeout(Duration::from_secs(5), command.output())
        .await
        .ok()?
        .ok()?;
    finished
        .status
        .success()
        .then(|| String::from_utf8_lossy(&finished.stdout).into_owned())
}
