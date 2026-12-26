//! Windows Subsystem for Linux: which distribution a shell launch starts, and
//! how Windows and that distribution each name the same file (port of
//! shared/src/wsl.ts).

use crate::js;

/// Options of wsl.exe that say where a session starts, each followed by a value.
const VALUE_OPTIONS: [&str; 7] = [
    "-d",
    "--distribution",
    "--distribution-id",
    "-u",
    "--user",
    "--cd",
    "--shell-type",
];
const DISTRIBUTION_OPTIONS: [&str; 2] = ["-d", "--distribution"];
/// What follows these is a command to run instead of the login shell.
const COMMAND_OPTIONS: [&str; 3] = ["-e", "--exec", "--"];
/// Options that make a session another one than the distribution's own:
/// another user's, or the system distribution's.
const OTHER_SESSION_OPTIONS: [&str; 3] = ["-u", "--user", "--system"];

/// The WSL session a shell launch opens.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslLaunch {
    /// None for the default distribution.
    pub distribution: Option<String>,
    /// The arguments that choose the distribution, user and folder.
    pub options: Vec<String>,
    /// It runs a command rather than the user's login shell.
    pub command: bool,
}

/// The WSL session a shell launch opens. None for another program, and for
/// wsl.exe asked to manage WSL (--list, --shutdown) rather than to enter a
/// distribution.
pub fn wsl_launch<S: AsRef<str>>(shell: Option<&str>, args: &[S]) -> Option<WslLaunch> {
    let shell = js::js_trim(shell?);
    // A path with spaces is often saved in quotes.
    let unquoted = shell
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(shell);
    let executable = unquoted.rsplit(['\\', '/']).next()?.to_lowercase();
    if executable != "wsl" && executable != "wsl.exe" {
        return None;
    }

    let mut options = Vec::new();
    let mut distribution = None;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_ref();
        if VALUE_OPTIONS.contains(&argument) {
            index += 1;
            // wsl.exe explains a missing value better than a guess would.
            let value = args.get(index)?.as_ref();
            if DISTRIBUTION_OPTIONS.contains(&argument) {
                distribution = Some(value.to_owned());
            }
            options.push(argument.to_owned());
            options.push(value.to_owned());
        } else if argument == "~" || argument == "--system" {
            options.push(argument.to_owned());
        } else if COMMAND_OPTIONS.contains(&argument) || !argument.starts_with('-') {
            return Some(WslLaunch {
                distribution,
                options,
                command: true,
            });
        } else {
            return None;
        }
        index += 1;
    }
    Some(WslLaunch {
        distribution,
        options,
        command: false,
    })
}

/// The distribution a shell launch stands for: the one it names, where it
/// opens that distribution's login shell as its default user. A launch that
/// runs a command there, or acts as another user, is something in the
/// distribution and not the distribution.
pub fn wsl_distribution_of<S: AsRef<str>>(shell: Option<&str>, args: &[S]) -> Option<String> {
    let found = wsl_launch(shell, args)?;
    if found.command {
        return None;
    }
    let distribution = found.distribution.filter(|name| !name.is_empty())?;
    if found
        .options
        .iter()
        .any(|option| OTHER_SESSION_OPTIONS.contains(&option.as_str()))
    {
        return None;
    }
    Some(distribution)
}

/// The server name Windows shares the distributions' files under.
pub const WSL_SHARE: &str = "wsl.localhost";

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// What a JavaScript regular expression's dot leaves out.
fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// A distribution and a path inside it, as wsl_share_parts reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslSharePath {
    pub distribution: String,
    pub path: String,
}

/// The distribution and its own path behind \\wsl.localhost\<name>\...; None
/// for any other path.
pub fn wsl_share_parts(native_path: &str) -> Option<WslSharePath> {
    let mut chars = native_path.chars();
    if !(chars.next().is_some_and(is_separator) && chars.next().is_some_and(is_separator)) {
        return None;
    }
    let rest = chars.as_str();
    let server_len = rest.find(is_separator)?;
    let server = &rest[..server_len];
    if !server.eq_ignore_ascii_case("wsl$") && !server.eq_ignore_ascii_case(WSL_SHARE) {
        return None;
    }
    let rest = rest[server_len..].trim_start_matches(is_separator);
    let name_len = rest.find(is_separator).unwrap_or(rest.len());
    let (distribution, inside) = rest.split_at(name_len);
    if distribution.is_empty() || inside.chars().any(is_line_terminator) {
        return None;
    }
    let parts: Vec<&str> = inside
        .split(is_separator)
        .filter(|part| !part.is_empty())
        .collect();
    Some(WslSharePath {
        distribution: distribution.to_owned(),
        path: format!("/{}", parts.join("/")),
    })
}

/// The path Windows knows a distribution's path by: the drive itself for one
/// below /mnt, else the share Windows serves the distribution's files on.
pub fn wsl_windows_path(linux_path: &str, distribution: &str) -> String {
    if let Some((drive, inside)) = mounted_drive(linux_path) {
        let parts: Vec<&str> = inside.split('/').filter(|part| !part.is_empty()).collect();
        return format!("{}:\\{}", drive.to_ascii_uppercase(), parts.join("\\"));
    }
    let mut parts = vec!["\\", WSL_SHARE, distribution];
    parts.extend(linux_path.split('/').filter(|part| !part.is_empty()));
    parts.join("\\")
}

/// /mnt/<letter> and what follows it, for a path on a mounted Windows drive.
fn mounted_drive(linux_path: &str) -> Option<(char, &str)> {
    let rest = linux_path.strip_prefix("/mnt/")?;
    let drive = rest.chars().next().filter(char::is_ascii_lowercase)?;
    let inside = match &rest[1..] {
        "" => "",
        after => after.strip_prefix('/')?,
    };
    (!inside.chars().any(is_line_terminator)).then_some((drive, inside))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [&str; 0] = [];

    fn launch(distribution: Option<&str>, options: &[&str], command: bool) -> Option<WslLaunch> {
        Some(WslLaunch {
            distribution: distribution.map(str::to_owned),
            options: options.iter().map(|option| (*option).to_owned()).collect(),
            command,
        })
    }

    #[test]
    fn reads_the_distribution_and_where_the_shell_starts() {
        assert_eq!(
            wsl_launch(Some("wsl.exe"), &["-d", "Ubuntu", "--cd", "~"]),
            launch(Some("Ubuntu"), &["-d", "Ubuntu", "--cd", "~"], false)
        );
        assert_eq!(
            wsl_launch(Some("\"C:\\Windows\\System32\\WSL.EXE\""), &["~"]),
            launch(None, &["~"], false)
        );
        assert_eq!(wsl_launch(Some("wsl"), &NONE), launch(None, &[], false));
    }

    #[test]
    fn separates_a_command_from_the_options_before_it() {
        for command in [
            vec!["-e", "tmux"],
            vec!["--exec", "tmux"],
            vec!["--", "tmux"],
            vec!["tmux", "-d", "x"],
        ] {
            let mut args = vec!["-u", "root"];
            args.extend(command);
            assert_eq!(
                wsl_launch(Some("wsl.exe"), &args),
                launch(None, &["-u", "root"], true)
            );
        }
    }

    #[test]
    fn is_not_a_session_for_another_program_or_a_management_command() {
        assert_eq!(wsl_launch(Some("pwsh.exe"), &["-d", "Ubuntu"]), None);
        assert_eq!(wsl_launch(None, &NONE), None);
        assert_eq!(wsl_launch(Some("wsl.exe"), &["--shutdown"]), None);
        assert_eq!(wsl_launch(Some("wsl.exe"), &["--list", "--verbose"]), None);
        assert_eq!(wsl_launch(Some("wsl.exe"), &["-d"]), None);
    }

    #[test]
    fn the_distribution_is_the_one_named_entered_by_its_login_shell_as_its_own_user() {
        assert_eq!(
            wsl_distribution_of(Some("wsl.exe"), &["-d", "Ubuntu"]).as_deref(),
            Some("Ubuntu")
        );
        assert_eq!(
            wsl_distribution_of(Some("wsl.exe"), &["--distribution", "Ubuntu", "--cd", "~"])
                .as_deref(),
            Some("Ubuntu")
        );
    }

    #[test]
    fn the_distribution_is_none_for_a_launch_that_is_only_something_in_it() {
        for args in [
            vec!["-d", "Ubuntu", "-u", "root"],
            vec!["-d", "Ubuntu", "--user", "root"],
            vec!["-d", "Ubuntu", "--system"],
            vec!["-d", "Ubuntu", "--exec", "top"],
            // The default distribution has no name here.
            vec![],
        ] {
            assert_eq!(
                wsl_distribution_of(Some("wsl.exe"), &args),
                None,
                "{args:?}"
            );
        }
        assert_eq!(
            wsl_distribution_of(Some("pwsh.exe"), &["-d", "Ubuntu"]),
            None
        );
    }

    #[test]
    fn names_a_file_of_a_distribution_as_windows_does() {
        assert_eq!(
            wsl_windows_path("/home/me/a b", "Ubuntu"),
            "\\\\wsl.localhost\\Ubuntu\\home\\me\\a b"
        );
        assert_eq!(wsl_windows_path("/", "Ubuntu"), "\\\\wsl.localhost\\Ubuntu");
        assert_eq!(
            wsl_windows_path("/mnt/c/Users/me", "Ubuntu"),
            "C:\\Users\\me"
        );
        assert_eq!(wsl_windows_path("/mnt/d", "Ubuntu"), "D:\\");
        assert_eq!(
            wsl_windows_path("/mnt/wsl/x", "Ubuntu"),
            "\\\\wsl.localhost\\Ubuntu\\mnt\\wsl\\x"
        );
    }

    #[test]
    fn reads_the_distribution_out_of_a_share_path() {
        let parts = |distribution: &str, path: &str| {
            Some(WslSharePath {
                distribution: distribution.to_owned(),
                path: path.to_owned(),
            })
        };
        assert_eq!(
            wsl_share_parts("\\\\wsl$\\Ubuntu\\home\\me"),
            parts("Ubuntu", "/home/me")
        );
        assert_eq!(
            wsl_share_parts("//wsl.localhost/Ubuntu/"),
            parts("Ubuntu", "/")
        );
        assert_eq!(wsl_share_parts("\\\\server\\share\\home"), None);
        assert_eq!(wsl_share_parts("C:\\Users"), None);
    }
}
