//! Shell integration for local terminals: rc shims that report the command
//! lifecycle via OSC 133 (FinalTerm): `D;<exit code>` when a command finishes,
//! `C` when one starts. The terminal turns them into failed-command marks in
//! the scrollbar, the same mechanism VS Code uses. The shims source the user's
//! own startup files first, so prompts and plugins are untouched.
//!
//! The generated file contents are byte-for-byte those of the TypeScript
//! implementation (`server/src/local/shell-integration.ts`). The shim texts live in
//! `muxus_core::shell_integration`, shared with the SSH integration.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use crate::platform::{Platform, env_var};

pub use muxus_core::shell_integration::{
    LOCAL_BASH_INIT as BASH_INIT, SHELL_CWD_REPORT, ZSHENV, ZSHRC,
};

/// Read by login shells only, which is how WSL starts one.
pub static ZPROFILE: LazyLock<String> = LazyLock::new(|| {
    ZSHENV.replace(".zshenv", ".zprofile").replacen(
        "# then returns to the shim so .zshrc can hook in.",
        "# then returns to the shim for .zshrc.",
        1,
    )
});

/// Write the shim files under `root` (idempotent).
pub fn write_integration_files(root: &Path) -> io::Result<()> {
    let zsh = root.join("zsh");
    create_private_dir(&zsh)?;
    let files: [(&str, &str); 4] = [
        ("zsh/.zshenv", ZSHENV),
        ("zsh/.zprofile", &ZPROFILE),
        ("zsh/.zshrc", ZSHRC),
        ("bash-init.bash", BASH_INIT),
    ];
    for (rel, content) in files {
        let path = root.join(rel);
        fs::write(&path, content)?;
        set_mode(&path, 0o644)?;
    }
    Ok(())
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// Where the shim files live for an environment: `$XDG_CACHE_HOME/muxus/shell-integration`,
/// or `~/.cache/muxus/shell-integration`.
pub fn integration_dir(env: &HashMap<String, String>, home: &Path) -> PathBuf {
    let base = env
        .get("XDG_CACHE_HOME")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache"));
    base.join("muxus").join("shell-integration")
}

/// Shim directory for this process (written once per process); `None` when
/// it could not be written.
pub fn integration_root() -> Option<PathBuf> {
    static ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let env: HashMap<String, String> = std::env::vars().collect();
        let home = crate::pty::home_dir(&env)?;
        let root = integration_dir(&env, &home);
        write_integration_files(&root).ok()?;
        Some(root)
    })
    .clone()
}

/// Spawn arguments and environment that switch integration on for one shell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellIntegration {
    /// Go before the profile's own arguments.
    pub args: Vec<String>,
    /// Go after the profile's own arguments.
    pub last_args: Vec<String>,
    pub env: HashMap<String, String>,
}

// cmd.exe expands $E to ESC and $P to its current drive and directory every
// time it draws a prompt. Prefixing the user's prompt with this invisible OSC
// property gives Windows local terminals the same live cwd reports as the
// bash/zsh shims without replacing the visible prompt.
const CMD_CWD_PROMPT_PREFIX: &str = r"$E]133;P;CwdRaw=$P$E\";

// What a wrapped PowerShell function does before the function it stands for. The report goes
// out through the host, which writes Unicode: `[Console]` would turn every character outside
// the console's code page into `?`. Only a folder on disk is reported, not a registry key or a
// certificate store. The wrapped function then finds `$?` as it would have without the wrapper.
macro_rules! powershell_report_cwd {
    () => {
        concat!(
            "$__muxus_ok = $?; ",
            "try { ",
            "$__muxus_at = $ExecutionContext.SessionState.Path.CurrentLocation; ",
            "if ($__muxus_at.Provider.Name -eq 'FileSystem') { ",
            r"$Host.UI.Write([string][char]27 + ']133;P;Cwd=' + $__muxus_at.ProviderPath.Replace('\', '\\').Replace(';', '\x3b') + [char]7) ",
            "} ",
            "} catch {}; ",
            "if (-not $__muxus_ok) { Write-Error '' -ErrorAction Ignore };",
        )
    };
}

/// PowerShell has no startup file to redirect and no prompt variable: it gets this as its
/// startup command, which runs after the user's profile. So the prompt wrapped here is the one
/// the profile left, a prompt theme's included, and it draws as before: what it returns is
/// passed on untouched.
///
/// The folder is reported from the prompt and from the line reader, because each is a function
/// something else may replace later: a prompt theme started in the session takes the prompt,
/// importing PSReadLine again takes the line reader. One of the two is enough. A profile that
/// is loaded again and does both leaves neither, and the folder is no longer followed.
///
/// A session whose language mode is restricted may not call into the host, and is left alone.
///
/// Passed inline rather than as a file: a script file would not run under the execution policy
/// Windows PowerShell starts with.
pub const POWERSHELL_CWD_REPORT: &str = concat!(
    "if ($ExecutionContext.SessionState.LanguageMode -eq 'FullLanguage') { ",
    "if ($function:prompt) { ",
    "$global:__muxus_prompt = $function:prompt; ",
    "function global:prompt { ",
    powershell_report_cwd!(),
    " & $global:__muxus_prompt } ",
    "}; ",
    "if ($function:PSConsoleHostReadLine) { ",
    "$global:__muxus_readline = $function:PSConsoleHostReadLine; ",
    "function global:PSConsoleHostReadLine { [System.Diagnostics.DebuggerHidden()] param() ",
    powershell_report_cwd!(),
    " & $global:__muxus_readline } ",
    "} ",
    "}",
);

/// PowerShell's parameters that leave it the interactive shell it is without them: the name,
/// the shortest spelling PowerShell accepts for it, and whether a value follows.
const POWERSHELL_SHELL_PARAMETERS: [(&str, &str, bool); 12] = [
    ("nologo", "nol", false),
    ("noprofile", "nop", false),
    ("noexit", "noe", false),
    ("login", "l", false),
    ("interactive", "i", false),
    ("noprofileloadtime", "noprofileloadtime", false),
    ("sta", "sta", false),
    ("mta", "mta", false),
    ("executionpolicy", "ex", true),
    ("ep", "ep", true),
    ("workingdirectory", "wo", true),
    ("wd", "wd", true),
];

/// Whether a startup command can follow these arguments. PowerShell reads everything after
/// `-Command` as the command, and runs one command or one file: a profile that names its own,
/// or passes anything not known here to leave the shell as it is, starts the way it was written.
pub fn powershell_takes_startup_command(args: &[String]) -> bool {
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        let key = argument
            .strip_prefix("--")
            .or_else(|| argument.strip_prefix(['-', '/']))
            .filter(|key| !key.is_empty())
            .map(str::to_lowercase);
        let parameter = key.as_deref().and_then(|key| {
            POWERSHELL_SHELL_PARAMETERS
                .iter()
                .find(|(name, shortest, _)| name.starts_with(key) && key.len() >= shortest.len())
        });
        let Some((_, _, takes_value)) = parameter else {
            return false;
        };
        if *takes_value {
            index += 1;
            if index >= args.len() {
                return false;
            }
        }
        index += 1;
    }
    true
}

fn is_powershell(name: &str) -> bool {
    matches!(
        name.strip_suffix(".exe").unwrap_or(name),
        "pwsh" | "pwsh-preview" | "powershell"
    )
}

/// The last path component, split the way the platform splits paths.
fn shell_basename(shell: &str, platform: Platform) -> &str {
    let separators: &[char] = if platform == Platform::Windows {
        &['\\', '/']
    } else {
        &['/']
    };
    let trimmed = shell.trim_end_matches(separators);
    trimmed.rsplit(separators).next().unwrap_or(trimmed)
}

/// Spawn arguments and env that switch integration on for a given shell.
/// Unrecognized shells spawn untouched (fish emits OSC 133 on its own).
/// `own_args` are the arguments the profile itself passes to the shell.
pub fn shell_integration(
    shell: &str,
    base_env: &HashMap<String, String>,
    root: Option<&Path>,
    platform: Platform,
    own_args: &[String],
) -> ShellIntegration {
    let none = ShellIntegration::default();
    if platform == Platform::Windows {
        let name = shell_basename(shell, platform).to_lowercase();
        if is_powershell(&name) {
            if !powershell_takes_startup_command(own_args) {
                return none;
            }
            return ShellIntegration {
                last_args: vec![
                    "-NoExit".to_string(),
                    "-Command".to_string(),
                    POWERSHELL_CWD_REPORT.to_string(),
                ],
                ..none
            };
        }
        if name != "cmd" && name != "cmd.exe" {
            return none;
        }
        let prompt = env_var(base_env, "PROMPT", platform)
            .filter(|prompt| !prompt.is_empty())
            .map(String::as_str)
            .unwrap_or("$P$G");
        return ShellIntegration {
            env: HashMap::from([(
                "PROMPT".to_string(),
                format!("{CMD_CWD_PROMPT_PREFIX}{prompt}"),
            )]),
            ..none
        };
    }
    let Some(root) = root else { return none };
    match shell_basename(shell, platform) {
        "zsh" => {
            let mut env = HashMap::from([(
                "ZDOTDIR".to_string(),
                root.join("zsh").to_string_lossy().into_owned(),
            )]);
            if let Some(user) = base_env
                .get("ZDOTDIR")
                .map(|value| value.trim())
                .filter(|v| !v.is_empty())
            {
                env.insert("MUXUS_USER_ZDOTDIR".to_string(), user.to_string());
            }
            ShellIntegration { env, ..none }
        }
        "bash" => ShellIntegration {
            args: vec![
                "--init-file".to_string(),
                root.join("bash-init.bash").to_string_lossy().into_owned(),
            ],
            ..none
        },
        _ => none,
    }
}
