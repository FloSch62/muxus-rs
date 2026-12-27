//! What the OS calls its default browser (`app.getApplicationNameForProtocol('https://')` in
//! `electron/src/link-ipc.ts`): an app name, a bundle or program identifier, or a desktop
//! entry on Linux. [`super::known_browser_named`] tells which browser it is.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::BrowserEnvironment;

/// The default browser as this system names it; `None` when it cannot be told.
pub fn default_browser_name(environment: &BrowserEnvironment) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let handlers = output(
            "/usr/bin/defaults",
            &[
                "read",
                "com.apple.LaunchServices/com.apple.launchservices.secure",
                "LSHandlers",
            ],
            environment,
        )?;
        mac_https_handler(&handlers)
    }
    #[cfg(windows)]
    {
        let choice = output(
            "reg",
            &[
                "query",
                r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
                "/v",
                "ProgId",
            ],
            environment,
        )?;
        windows_prog_id(&choice).map(|id| windows_prog_id_name(&id))
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        // As Chromium asks on Linux; the second question is the one xdg-settings itself
        // falls back to on a desktop it does not know.
        output(
            "xdg-settings",
            &["get", "default-url-scheme-handler", "https"],
            environment,
        )
        .or_else(|| {
            output(
                "xdg-mime",
                &["query", "default", "x-scheme-handler/https"],
                environment,
            )
        })
    }
}

/// What a short command prints, trimmed; `None` when it fails, prints nothing or hangs.
fn output(program: &str, arguments: &[&str], environment: &BrowserEnvironment) -> Option<String> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    #[cfg(windows)]
    {
        // No console window flashing up behind the app.
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut text).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// The bundle that handles `https` links among the handlers `defaults read` prints, such as
/// `com.google.chrome`. Safari as the default is usually no entry at all.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
pub(super) fn mac_https_handler(handlers: &str) -> Option<String> {
    let mut role: Option<String> = None;
    for line in handlers.lines() {
        let line = line.trim();
        if line == "{" {
            role = None;
        } else if let Some(value) = line.strip_prefix("LSHandlerRoleAll =") {
            let value = value.trim().trim_end_matches(';').trim_matches('"');
            if value != "-" && !value.is_empty() {
                role = Some(value.to_owned());
            }
        } else if line == "LSHandlerURLScheme = https;" {
            return role;
        }
    }
    None
}

/// The `ProgId` value `reg query` prints.
#[cfg_attr(not(any(test, windows)), allow(dead_code))]
pub(super) fn windows_prog_id(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some("ProgId") && words.next() == Some("REG_SZ"))
            .then(|| words.next().map(str::to_owned))
            .flatten()
    })
}

/// A Windows program identifier as a name the known browsers are told by. Chrome registers
/// as `ChromeHTML`, which does not say whose Chrome it is; the others name themselves.
pub fn windows_prog_id_name(prog_id: &str) -> String {
    let lower = prog_id.to_lowercase();
    if lower == "chromehtml" || lower.starts_with("chromehtml.") {
        "Google Chrome".to_owned()
    } else {
        prog_id.to_owned()
    }
}
