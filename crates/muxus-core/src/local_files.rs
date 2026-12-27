//! Paths of this computer as the file browser writes them (port of
//! shared/src/local-files.ts).

use crate::wsl::{WSL_SHARE, wsl_share_parts};

/// The connection id the file routes use for this computer's own files.
pub const LOCAL_FILES_CONNECTION: &str = "local";

/// The folder beside the drives that holds the installed WSL distributions.
pub const WSL_BROWSER_ROOT: &str = "/wsl.localhost";

/// The drive letter of a native Windows path that starts with one: C:\, C:/ or C: alone.
fn windows_drive(native_path: &str) -> Option<char> {
    let mut chars = native_path.chars();
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    match chars.next() {
        None | Some('\\' | '/') => Some(drive),
        Some(_) => None,
    }
}

/// The drive letter of a browser path below a drive: /C: or /C:/...
fn browser_drive(browser_path: &str) -> Option<char> {
    let mut chars = browser_path.chars();
    if chars.next() != Some('/') {
        return None;
    }
    let drive = chars.next().filter(char::is_ascii_alphabetic)?;
    if chars.next() != Some(':') {
        return None;
    }
    match chars.next() {
        None | Some('/') => Some(drive),
        Some(_) => None,
    }
}

/// A path of this computer as the file browser writes it: always with /
/// separators and one root. On Windows C:\Users\me is /C:/Users/me, a drive is
/// /C: and / lists the drives. The files of a WSL distribution are below
/// /wsl.localhost/<name>. None for a path the browser cannot show: a relative
/// one or another network share.
pub fn local_browser_path(native_path: &str, windows: bool) -> Option<String> {
    if !windows {
        return native_path.starts_with('/').then(|| native_path.to_owned());
    }
    let Some(drive) = windows_drive(native_path) else {
        let share = wsl_share_parts(native_path)?;
        let inside = if share.path == "/" { "" } else { &share.path };
        return Some(format!("{WSL_BROWSER_ROOT}/{}{inside}", share.distribution));
    };
    let mut parts = vec![format!("{}:", drive.to_ascii_uppercase())];
    parts.extend(
        native_path[2..]
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
            .map(str::to_owned),
    );
    Some(format!("/{}", parts.join("/")))
}

/// The path the operating system knows a browser path by. None on Windows for
/// a path that names no drive or distribution, the lists of them included.
pub fn local_native_path(browser_path: &str, windows: bool) -> Option<String> {
    if !windows {
        return Some(browser_path.to_owned());
    }
    let Some(drive) = browser_drive(browser_path) else {
        let below = browser_path
            .strip_prefix(WSL_BROWSER_ROOT)
            .filter(|rest| rest.starts_with('/'))?;
        let mut parts = below.split('/').filter(|part| !part.is_empty());
        let distribution = parts.next()?;
        let inside: Vec<&str> = parts.collect();
        // The root of a share keeps its last separator, as the root of a drive does.
        return Some(format!(
            "\\\\{WSL_SHARE}\\{distribution}\\{}",
            inside.join("\\")
        ));
    };
    let rest: Vec<&str> = browser_path[3..]
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    Some(format!(
        "{}:\\{}",
        drive.to_ascii_uppercase(),
        rest.join("\\")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn are_the_paths_themselves_where_the_file_system_has_one_root() {
        assert_eq!(
            local_browser_path("/home/me/notes.txt", false).as_deref(),
            Some("/home/me/notes.txt")
        );
        assert_eq!(local_browser_path("/", false).as_deref(), Some("/"));
        assert_eq!(
            local_native_path("/home/me/notes.txt", false).as_deref(),
            Some("/home/me/notes.txt")
        );
    }

    #[test]
    fn shows_nothing_for_a_path_that_is_not_absolute() {
        assert_eq!(local_browser_path("notes.txt", false), None);
        assert_eq!(local_browser_path("", false), None);
    }

    #[test]
    fn puts_a_windows_drive_below_one_root() {
        assert_eq!(
            local_browser_path("C:\\Users\\me", true).as_deref(),
            Some("/C:/Users/me")
        );
        assert_eq!(local_browser_path("c:\\", true).as_deref(), Some("/C:"));
        assert_eq!(local_browser_path("D:", true).as_deref(), Some("/D:"));
        assert_eq!(
            local_browser_path("C:/Users//me/", true).as_deref(),
            Some("/C:/Users/me")
        );
    }

    #[test]
    fn has_no_place_for_a_windows_path_without_a_drive() {
        assert_eq!(
            local_browser_path("\\\\server\\share\\file.txt", true),
            None
        );
        assert_eq!(local_browser_path("/home/me", true), None);
        assert_eq!(local_browser_path("Users\\me", true), None);
    }

    #[test]
    fn gives_windows_its_own_paths_back() {
        assert_eq!(
            local_native_path("/C:/Users/me", true).as_deref(),
            Some("C:\\Users\\me")
        );
        assert_eq!(local_native_path("/C:", true).as_deref(), Some("C:\\"));
        assert_eq!(local_native_path("/c:/", true).as_deref(), Some("C:\\"));
    }

    #[test]
    fn names_no_windows_path_for_the_list_of_drives_or_a_path_outside_them() {
        assert_eq!(local_native_path("/", true), None);
        assert_eq!(local_native_path("/Users/me", true), None);
        assert_eq!(local_native_path("C:\\Users", true), None);
    }

    #[test]
    fn round_trips_a_windows_path() {
        let native = "E:\\work\\site\\index.html";
        let browser = local_browser_path(native, true).unwrap();
        assert_eq!(local_native_path(&browser, true).as_deref(), Some(native));
    }

    #[test]
    fn shows_distributions_in_the_file_browser_beside_the_drives() {
        assert_eq!(
            local_browser_path("\\\\wsl$\\Ubuntu\\home\\me", true).as_deref(),
            Some("/wsl.localhost/Ubuntu/home/me")
        );
        assert_eq!(
            local_browser_path("\\\\wsl.localhost\\Ubuntu\\", true).as_deref(),
            Some("/wsl.localhost/Ubuntu")
        );
        assert_eq!(
            local_native_path("/wsl.localhost/Ubuntu/home/me", true).as_deref(),
            Some("\\\\wsl.localhost\\Ubuntu\\home\\me")
        );
        assert_eq!(
            local_native_path("/wsl.localhost/Ubuntu", true).as_deref(),
            Some("\\\\wsl.localhost\\Ubuntu\\")
        );
        assert_eq!(local_native_path("/wsl.localhost", true), None);
        assert_eq!(local_native_path("/wsl.localhost/", true), None);
        assert_eq!(
            local_browser_path("/wsl.localhost/x", false).as_deref(),
            Some("/wsl.localhost/x")
        );
    }
}
