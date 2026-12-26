//! The locale a local terminal starts with on macOS (`server/src/local/terminal-locale.ts`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::platform::Platform;

/// What decides how a program reads characters, the strongest first.
const CHARACTER_LOCALE: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];

/// macOS keeps one folder here for each locale it has.
const MACOS_LOCALES: &str = "/usr/share/locale";

static SYSTEM_LOCALE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([a-z]{2,3})(?:[-_][a-z]{4})?[-_]([a-z]{2}|\d{3})").expect("valid regex")
});

/// A system locale such as `de-DE`, `zh-Hans-CN` or `en_US@rg=dezzzz` under the name programs
/// know it by: `de_DE.UTF-8`. Nothing for one without a region.
pub fn posix_locale_name(system_locale: Option<&str>) -> Option<String> {
    let locale = system_locale?.trim();
    let found = SYSTEM_LOCALE.captures(locale)?;
    // The region ends there: `de-DEU` has none this knows.
    let rest = &locale[found.get(0)?.end()..];
    if rest.starts_with(|next: char| next.is_ascii_alphanumeric()) {
        return None;
    }
    Some(format!(
        "{}_{}.UTF-8",
        found[1].to_ascii_lowercase(),
        found[2].to_ascii_uppercase()
    ))
}

/// Whether this Mac has the locale of that name.
pub fn macos_locale_installed(name: &str) -> bool {
    Path::new(MACOS_LOCALES).join(name).exists()
}

/// The locale a local terminal is given when it would start without one.
///
/// macOS starts an app from the Finder or the Dock with no locale variables, and a shell
/// without them takes every byte for a character of its own: `Ä` and `ß` cannot be typed, and
/// an editor shows a `?` for each byte of a letter outside ASCII. Terminal gives its shells the
/// system's locale for that reason, and so does this: `LANG`, or only `LC_CTYPE=UTF-8` for a
/// language and region macOS has no locale for, such as English in Germany. A locale that is
/// set already stays, whatever it is. Elsewhere the desktop session sets one for every program
/// it starts.
pub fn terminal_locale(
    env: &HashMap<String, String>,
    system_locale: Option<&str>,
    platform: Platform,
    installed: impl Fn(&str) -> bool,
) -> Vec<(String, String)> {
    if platform != Platform::MacOs {
        return Vec::new();
    }
    if CHARACTER_LOCALE
        .iter()
        .any(|name| env.get(*name).is_some_and(|value| !value.is_empty()))
    {
        return Vec::new();
    }
    match posix_locale_name(system_locale).filter(|name| installed(name)) {
        Some(name) => vec![("LANG".to_string(), name)],
        None => vec![("LC_CTYPE".to_string(), "UTF-8".to_string())],
    }
}

/// The locale of this computer, such as `de-DE`. Only macOS is asked: nothing else reads it.
pub fn system_locale() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        static LOCALE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        LOCALE.get_or_init(sys_locale::get_locale).clone()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}
