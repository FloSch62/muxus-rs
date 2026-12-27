//! Local terminal sessions on a pseudo-terminal.
//!
//! Port of `server/src/local/pty-manager.ts` plus the local branch of
//! `server/src/ws/terminal-socket.ts` (startup command, exit reporting).

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use muxus_core::stream::{
    TerminalSize, TransportChannels, TransportEvent, TransportFeedback, TransportInput,
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use regex::Regex;

use crate::platform::{Platform, env_var, set_env_var};
use crate::profile::LocalProfile;
use crate::shell_integration::{integration_root, shell_integration};
use crate::terminal_locale::{macos_locale_installed, system_locale, terminal_locale};
use crate::windows_executable::find_windows_executable;
use crate::wsl::distributions::{WslSession, wsl_terminal_environment};
use crate::wsl::hosts::wsl_environment_argv;
use muxus_core::wsl::wsl_launch;

/// The terminal type local terminals (and SSH sessions) announce.
pub const DEFAULT_TERM: &str = "xterm-256color";

/// How much recent output the startup-command prompt detector keeps.
const STARTUP_OUTPUT_WINDOW: usize = 8192;
/// Queue depth of the transport channels a local session hands out.
const CHANNEL_CAPACITY: usize = 256;
/// After the shell exits, how long trailing output may take to drain before
/// the exit is reported anyway (a background job can hold the pty open).
const EXIT_DRAIN_GRACE: Duration = Duration::from_secs(1);

/// The environment a local terminal is launched from: the variables it
/// inherits, where the shell integration shims live, and the platform.
#[derive(Debug, Clone)]
pub struct LocalEnvironment {
    pub vars: HashMap<String, String>,
    /// Shim directory from [`integration_root`]; `None` disables integration.
    pub integration_root: Option<PathBuf>,
    pub platform: Platform,
    /// The locale of this computer, such as `de-DE`, for a terminal that would start without
    /// one (macOS).
    pub system_locale: Option<String>,
}

impl LocalEnvironment {
    /// This process's environment, with the shims written to the cache directory.
    pub fn current() -> Self {
        Self {
            vars: std::env::vars().collect(),
            integration_root: integration_root(),
            platform: Platform::current(),
            system_locale: system_locale(),
        }
    }
}

/// The user's home directory for an environment: `$HOME` (`%USERPROFILE%` on
/// Windows) first, as Node's `os.homedir()` does.
pub fn home_dir(env: &HashMap<String, String>) -> Option<PathBuf> {
    let platform = Platform::current();
    let key = if platform == Platform::Windows {
        "USERPROFILE"
    } else {
        "HOME"
    };
    env_var(env, key, platform)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(std::env::home_dir)
}

/// The login shell a local terminal spawns when the profile has no override.
pub fn default_shell(env: &HashMap<String, String>, platform: Platform) -> String {
    default_shell_with(env, platform, |path| Path::new(path).exists())
}

fn default_shell_with(
    env: &HashMap<String, String>,
    platform: Platform,
    exists: impl Fn(&str) -> bool,
) -> String {
    if platform == Platform::Windows {
        return env_var(env, "COMSPEC", platform)
            .cloned()
            .unwrap_or_else(|| "powershell.exe".to_string());
    }
    if let Some(shell) = env
        .get("SHELL")
        .filter(|shell| !shell.is_empty() && exists(shell))
    {
        return shell.clone();
    }
    if exists("/bin/zsh") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    }
    .to_string()
}

/// Vars describing whatever terminal launched Muxus itself: wrong and
/// misleading inside PTYs that Muxus owns.
static HOST_TERMINAL_ENV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(TERMINFO|TERM_PROGRAM|TERM_PROGRAM_VERSION|VTE_VERSION|WT_SESSION|WT_PROFILE_ID|KONSOLE_VERSION|KONSOLE_DBUS_\w+|ITERM_SESSION_ID|GNOME_TERMINAL_\w+|KITTY_\w+|WEZTERM_\w+|ALACRITTY_\w+)$",
    )
    .expect("valid regex")
});

/// Whether an inherited variable describes the terminal that launched Muxus.
pub fn is_host_terminal_env(key: &str) -> bool {
    HOST_TERMINAL_ENV.is_match(key)
}

/// Shell integration arguments first, then the profile's own, then those the shell must read
/// last.
pub fn local_pty_args(
    profile: &LocalProfile,
    integration_args: &[String],
    integration_last_args: &[String],
) -> Vec<String> {
    integration_args
        .iter()
        .chain(profile.args.iter().flatten())
        .chain(integration_last_args)
        .cloned()
        .collect()
}

/// Normalize a saved startup action to terminal input. A PTY Enter is CR on
/// every supported platform; embedded newlines become separate Enter presses.
pub fn local_startup_input(command: Option<&str>) -> Option<String> {
    let trimmed = command?.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(format!(
        "{}\r",
        trimmed.replace("\r\n", "\r").replace('\n', "\r")
    ))
}

static SHELL_PROMPT_OSC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\](?:133|633);A(?:;[^\x07\x1b]*)?(?:\x07|\x1b\\)").expect("valid regex")
});
static ANSI_OSC: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("valid regex"));
static ANSI_CSI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").expect("valid regex"));
static COMMON_PROMPT_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:[$#>]|❯|➜)\s*$").expect("valid regex"));

/// Detect the first interactive prompt without feeding startup text into shell
/// initialization. OSC 133/633 is authoritative; the visible fallback covers
/// default cmd, PowerShell, POSIX, fish, and common themed prompts.
pub fn local_shell_prompt_ready(output: &str) -> bool {
    if SHELL_PROMPT_OSC.is_match(output) {
        return true;
    }
    let without_osc = ANSI_OSC.replace_all(output, "");
    let visible = ANSI_CSI.replace_all(&without_osc, "");
    let line = visible.rsplit(['\r', '\n']).next().unwrap_or("");
    COMMON_PROMPT_END.is_match(line)
}

/// Everything needed to start a local shell, resolved from a profile and an
/// environment. Kept separate from the spawn so it can be inspected and tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPtyPlan {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// The complete environment of the shell.
    pub env: HashMap<String, String>,
}

/// What a terminal Muxus owns says of itself unless this computer's environment says otherwise
/// (`TERMINAL_DEFAULTS`). Some programs look for "kitty" in the terminal name to enable inline
/// images, and `PI_*` tell the same of pictures and OSC 8 links. `TERM` stays separate so hosts
/// can go on using their xterm-256color entry.
pub const TERMINAL_DEFAULTS: [(&str, &str); 4] = [
    ("COLORTERM", "truecolor"),
    ("TERM_PROGRAM", "muxus-kitty"),
    ("PI_IMAGE_PROTOCOL", "kitty"),
    ("PI_HYPERLINKS", "1"),
];

/// The environment of a program running in a terminal Muxus owns (`ptyEnvironment`): the
/// terminal's defaults, then this computer's variables without the host terminal's own.
pub fn pty_environment(environment: &LocalEnvironment) -> HashMap<String, String> {
    let platform = environment.platform;
    let mut env: HashMap<String, String> = TERMINAL_DEFAULTS
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    for (key, value) in &environment.vars {
        if !is_host_terminal_env(key) {
            set_env_var(&mut env, key.clone(), value.clone(), platform);
        }
    }
    set_env_var(&mut env, "TERM".into(), DEFAULT_TERM.into(), platform);
    env
}

/// Where the macOS Rex app keeps its `rex`, below the home folder.
pub const REX_APP_CLI_DIR: &str = "Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS";

/// The macOS Rex app keeps its `rex` in its own support folder and puts it on no PATH. Its
/// terminals can still run `rex`, so Muxus's local shells get that folder too, last, so a `rex`
/// the user installed elsewhere is found first.
pub fn with_rex_app_cli(
    mut env: HashMap<String, String>,
    platform: Platform,
    home: &str,
    exists: impl Fn(&str) -> bool,
) -> HashMap<String, String> {
    if platform != Platform::MacOs {
        return env;
    }
    let dir = format!("{}/{REX_APP_CLI_DIR}", home.trim_end_matches('/'));
    let path = env.get("PATH");
    if path.is_some_and(|path| path.split(':').any(|folder| folder == dir))
        || !exists(&format!("{dir}/rex"))
    {
        return env;
    }
    let path = match path {
        Some(path) => format!("{path}:{dir}"),
        None => dir,
    };
    env.insert("PATH".to_string(), path);
    env
}

/// A terminal that has ended, as [`pty_start_failure`] reads it.
#[derive(Debug, Clone, Copy)]
pub struct EndedTerminal<'a> {
    /// 0 for a terminal that never had a process.
    pub pid: u32,
    pub exit_code: i64,
    pub shell: &'a str,
    pub cwd: Option<&'a str>,
}

/// Windows' status for a working folder that is no folder.
const ERROR_DIRECTORY: i64 = 267;

/// Why a terminal that has ended never ran, or nothing for one that did run. A Windows matter:
/// its status is then Windows' error code. Elsewhere a start that fails says why itself.
pub fn pty_start_failure(terminal: &EndedTerminal<'_>, platform: Platform) -> Option<String> {
    if platform != Platform::Windows || terminal.pid > 0 {
        return None;
    }
    let cwd = terminal.cwd.map(str::trim).filter(|cwd| !cwd.is_empty());
    if let (ERROR_DIRECTORY, Some(cwd)) = (terminal.exit_code, cwd) {
        return Some(format!("The folder “{cwd}” does not exist."));
    }
    let code = if terminal.exit_code > 0 {
        format!(" (Windows error {})", terminal.exit_code)
    } else {
        String::new()
    };
    Some(format!("“{}” could not be started{code}.", terminal.shell))
}

/// The file a pty starts, found here on Windows rather than left to the library's own lookup.
fn pty_executable(program: &str, environment: &LocalEnvironment) -> io::Result<String> {
    if environment.platform != Platform::Windows {
        return Ok(program.to_string());
    }
    find_windows_executable(program, &environment.vars).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("“{program}” was not found on this computer."),
        )
    })
}

static OS_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(os error (\d+)\)").expect("valid regex"));

/// What to tell of a shell that could not be started: on Windows the folder or the program it
/// failed on, with Windows' error code, as the terminal's last line.
fn start_failure(error: io::Error, plan: &LocalPtyPlan, cwd: Option<&str>) -> io::Error {
    let text = error.to_string();
    let code = OS_ERROR
        .captures_iter(&text)
        .last()
        .and_then(|found| found[1].parse().ok())
        .unwrap_or(-1);
    let ended = EndedTerminal {
        pid: 0,
        exit_code: code,
        shell: &plan.program,
        cwd,
    };
    match pty_start_failure(&ended, Platform::current()) {
        Some(message) => io::Error::new(error.kind(), message),
        None => error,
    }
}

/// Resolve the shell, arguments, working directory and environment of a local terminal.
/// `wsl` is what [`WslDistributions::prepare`] said of the distribution the profile enters.
///
/// [`WslDistributions::prepare`]: crate::wsl::distributions::WslDistributions::prepare
pub fn plan_local_pty(
    profile: &LocalProfile,
    environment: &LocalEnvironment,
    wsl: Option<&WslSession>,
) -> LocalPtyPlan {
    let platform = environment.platform;
    // A container, pod or console session runs its tool directly, with no
    // shell integration: the shell it ends up in belongs to the container.
    let entered = profile
        .environment
        .as_ref()
        .and_then(|target| muxus_core::environments::environment_argv(target).ok())
        .map(|argv| {
            wsl_environment_argv(
                profile.shell.as_deref(),
                profile.args.as_deref().unwrap_or_default(),
                argv,
                platform,
            )
        });
    let program = match &entered {
        Some(argv) => argv[0].clone(),
        None => profile
            .shell
            .as_deref()
            .map(str::trim)
            .filter(|shell| !shell.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| default_shell(&environment.vars, environment.platform)),
    };
    let integration = match &entered {
        Some(_) => crate::shell_integration::ShellIntegration::default(),
        None => shell_integration(
            &program,
            &environment.vars,
            environment.integration_root.as_deref(),
            platform,
            profile.args.as_deref().unwrap_or_default(),
        ),
    };
    let args = match &entered {
        Some(argv) => argv[1..].to_vec(),
        None => local_pty_args(profile, &integration.args, &integration.last_args),
    };
    let mut env = pty_environment(environment);
    if entered.is_none()
        && let Some(home) = home_dir(&environment.vars)
    {
        env = with_rex_app_cli(env, platform, &home.to_string_lossy(), |file| {
            Path::new(file).exists()
        });
    }
    let locale = terminal_locale(
        &env,
        environment.system_locale.as_deref(),
        platform,
        macos_locale_installed,
    );
    for (name, value) in locale.into_iter().chain(integration.env) {
        set_env_var(&mut env, name, value, platform);
    }
    if wsl_launch(Some(&program), &args).is_some() {
        let session = if entered.is_some() { None } else { wsl };
        env = wsl_terminal_environment(env, session, platform);
    }
    let cwd = profile
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty())
        .map(PathBuf::from)
        .or_else(|| home_dir(&environment.vars))
        .unwrap_or_else(|| PathBuf::from("/"));
    LocalPtyPlan {
        program,
        args,
        cwd,
        env,
    }
}

/// A running local terminal.
#[derive(Debug)]
pub struct LocalPty {
    /// The terminal-facing byte stream. Data, Resize and Close are honoured;
    /// Break has no meaning on a local pty and is ignored.
    pub channels: TransportChannels,
    /// The shell that was started.
    pub shell: String,
    pub process_id: Option<u32>,
}

fn pty_size(size: TerminalSize) -> PtySize {
    PtySize {
        rows: size.rows.max(1),
        cols: size.cols.max(1),
        pixel_width: size.pixel_width,
        pixel_height: size.pixel_height,
    }
}

/// Start a local shell on a new pseudo-terminal.
///
/// The returned channels follow `muxus_core::stream`: output arrives as
/// `Data`, the shell's end as `Exit` (code and signal). After the terminal
/// sends `Close` (or drops its input sender) the shell is hung up and no
/// further events arrive. The profile's startup command is typed once the
/// first interactive prompt shows. Runs on its own threads; no async runtime
/// is required.
pub fn spawn_local_pty(
    profile: &LocalProfile,
    size: TerminalSize,
    environment: &LocalEnvironment,
    wsl: Option<&WslSession>,
) -> io::Result<LocalPty> {
    let mut plan = plan_local_pty(profile, environment, wsl);
    plan.program = pty_executable(&plan.program, environment)?;
    let cwd = profile.cwd.as_deref();
    spawn_pty(
        plan.clone(),
        size,
        local_startup_input(profile.startup_command.as_deref()),
    )
    .map_err(|error| start_failure(error, &plan, cwd))
}

/// Start any program on a new pseudo-terminal, as [`spawn_local_pty`] starts a shell: the
/// system `ssh` of a host set to use it, for one.
pub fn spawn_pty_program(plan: LocalPtyPlan, size: TerminalSize) -> io::Result<LocalPty> {
    spawn_pty(plan, size, None)
}

fn spawn_pty(
    plan: LocalPtyPlan,
    size: TerminalSize,
    startup_input: Option<String>,
) -> io::Result<LocalPty> {
    let pair = native_pty_system()
        .openpty(pty_size(size))
        .map_err(io::Error::other)?;

    let mut command = CommandBuilder::new(&plan.program);
    command.args(&plan.args);
    command.cwd(&plan.cwd);
    command.env_clear();
    for (key, value) in &plan.env {
        command.env(key, value);
    }
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(io::Error::other)?;
    // The master only sees end-of-file once every slave handle is gone.
    drop(pair.slave);
    let process_id = child.process_id();
    let mut killer = child.clone_killer();
    let reader = pair.master.try_clone_reader().map_err(io::Error::other)?;
    let writer = pair.master.take_writer().map_err(io::Error::other)?;

    let (channels, ends) = TransportChannels::pair(CHANNEL_CAPACITY);
    let ended = Arc::new(AtomicBool::new(false));
    // A shell that has gone is not ended again: its process id may be another program's by then.
    let exited = Arc::new(AtomicBool::new(false));
    // Terminal input is counted for the stream's feedback once written; the
    // startup command typed on the user's behalf is not terminal input.
    let (write_tx, write_rx) = async_channel::bounded::<(Vec<u8>, bool)>(CHANNEL_CAPACITY);
    ends.feedback.track_written_input();
    let (reader_done_tx, reader_done_rx) = std::sync::mpsc::channel::<()>();

    spawn_writer(writer, write_rx, ends.feedback.clone());
    spawn_reader(
        reader,
        ends.events.clone(),
        write_tx.clone(),
        startup_input,
        ended.clone(),
        reader_done_tx,
    );

    // Exit: report once the shell is gone and its last output has drained.
    {
        let events = ends.events.clone();
        let ended = ended.clone();
        let exited = exited.clone();
        thread::Builder::new()
            .name("muxus-local-wait".into())
            .spawn(move || {
                let status = child.wait();
                exited.store(true, Ordering::SeqCst);
                let _ = reader_done_rx.recv_timeout(EXIT_DRAIN_GRACE);
                if ended.swap(true, Ordering::SeqCst) {
                    return;
                }
                let event = match status {
                    Ok(status) => TransportEvent::Exit {
                        code: Some(status.exit_code() as i32),
                        signal: status.signal().map(str::to_string),
                    },
                    Err(err) => TransportEvent::Error(err.to_string()),
                };
                let _ = events.send_blocking(event);
                events.close();
            })?;
    }

    // Input: keystrokes go to the writer thread, resizes to the master.
    {
        let master: Mutex<Box<dyn MasterPty + Send>> = Mutex::new(pair.master);
        let events = ends.events;
        let input = ends.input;
        thread::Builder::new()
            .name("muxus-local-input".into())
            .spawn(move || {
                loop {
                    match input.recv_blocking() {
                        Ok(TransportInput::Data(data)) => {
                            if write_tx.send_blocking((data, true)).is_err() {
                                break;
                            }
                        }
                        Ok(TransportInput::Resize(size)) => {
                            if let Ok(master) = master.lock() {
                                let _ = master.resize(pty_size(size));
                            }
                        }
                        Ok(TransportInput::Break { .. }) => {}
                        Ok(TransportInput::Close) | Err(_) => {
                            ended.store(true, Ordering::SeqCst);
                            if !exited.load(Ordering::SeqCst) {
                                let _ = killer.kill();
                            }
                            events.close();
                            break;
                        }
                    }
                }
                write_tx.close();
            })?;
    }

    Ok(LocalPty {
        channels,
        shell: plan.program,
        process_id,
    })
}

fn spawn_writer(
    mut writer: Box<dyn Write + Send>,
    queue: async_channel::Receiver<(Vec<u8>, bool)>,
    feedback: TransportFeedback,
) {
    let _ = thread::Builder::new()
        .name("muxus-local-write".into())
        .spawn(move || {
            while let Ok((data, terminal_input)) = queue.recv_blocking() {
                if writer
                    .write_all(&data)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
                if terminal_input {
                    feedback.input_written();
                }
            }
            feedback.close();
        });
}

fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    events: async_channel::Sender<TransportEvent>,
    writes: async_channel::Sender<(Vec<u8>, bool)>,
    mut startup_input: Option<String>,
    ended: Arc<AtomicBool>,
    done: std::sync::mpsc::Sender<()>,
) {
    let _ = thread::Builder::new()
        .name("muxus-local-read".into())
        .spawn(move || {
            let mut buffer = vec![0u8; 64 * 1024];
            let mut startup_output = String::new();
            let mut decoder = Utf8Tail::default();
            loop {
                let read = match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => read,
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let chunk = &buffer[..read];
                if startup_input.is_some() {
                    startup_output.push_str(&decoder.decode(chunk));
                    trim_to_last_chars(&mut startup_output, STARTUP_OUTPUT_WINDOW);
                    if local_shell_prompt_ready(&startup_output) {
                        let input = (startup_input.take().unwrap_or_default().into_bytes(), false);
                        startup_output = String::new();
                        if let Err(async_channel::TrySendError::Full(input)) =
                            writes.try_send(input)
                        {
                            let writes = writes.clone();
                            thread::spawn(move || writes.send_blocking(input));
                        }
                    }
                }
                if ended.load(Ordering::SeqCst)
                    || events
                        .send_blocking(TransportEvent::Data(chunk.to_vec()))
                        .is_err()
                {
                    break;
                }
            }
            let _ = done.send(());
        });
}

/// Keep only the newest `limit` characters.
fn trim_to_last_chars(text: &mut String, limit: usize) {
    let count = text.chars().count();
    if count > limit {
        let cut = text
            .char_indices()
            .nth(count - limit)
            .map(|(index, _)| index)
            .unwrap_or(0);
        text.drain(..cut);
    }
}

/// UTF-8 decoding that keeps a character split across reads for the next one.
#[derive(Default)]
struct Utf8Tail {
    pending: Vec<u8>,
}

impl Utf8Tail {
    fn decode(&mut self, chunk: &[u8]) -> String {
        self.pending.extend_from_slice(chunk);
        let keep = incomplete_suffix_len(&self.pending);
        let complete = self.pending.len() - keep;
        let text = String::from_utf8_lossy(&self.pending[..complete]).into_owned();
        self.pending.drain(..complete);
        text
    }
}

/// Length of a trailing, possibly valid but unfinished UTF-8 sequence.
fn incomplete_suffix_len(bytes: &[u8]) -> usize {
    for back in 1..=3.min(bytes.len()) {
        let byte = bytes[bytes.len() - back];
        if byte & 0b1100_0000 == 0b1000_0000 {
            continue;
        }
        let needed = match byte {
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return 0,
        };
        return if needed > back { back } else { 0 };
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shell_prefers_an_existing_shell_variable() {
        let env = HashMap::from([("SHELL".to_string(), "/usr/bin/fish".to_string())]);
        assert_eq!(
            default_shell_with(&env, Platform::Linux, |_| true),
            "/usr/bin/fish"
        );
        assert_eq!(
            default_shell_with(&env, Platform::Linux, |path| path == "/bin/zsh"),
            "/bin/zsh"
        );
        assert_eq!(
            default_shell_with(&env, Platform::Linux, |_| false),
            "/bin/bash"
        );
        assert_eq!(
            default_shell_with(&HashMap::new(), Platform::Windows, |_| true),
            "powershell.exe"
        );
    }

    #[test]
    fn default_shell_on_windows_reads_comspec_as_windows_spells_it() {
        let env = HashMap::from([(
            "ComSpec".to_string(),
            r"C:\Windows\system32\cmd.exe".to_string(),
        )]);
        assert_eq!(
            default_shell_with(&env, Platform::Windows, |_| true),
            r"C:\Windows\system32\cmd.exe"
        );
    }

    #[test]
    fn utf8_tail_keeps_split_characters() {
        let mut decoder = Utf8Tail::default();
        let check = "✓".as_bytes();
        assert_eq!(decoder.decode(&check[..1]), "");
        assert_eq!(decoder.decode(&check[1..]), "✓");
        assert_eq!(decoder.decode(b"a\xffb"), "a\u{fffd}b");
    }

    #[test]
    fn host_terminal_variables_are_recognized() {
        assert!(is_host_terminal_env("TERM_PROGRAM"));
        assert!(is_host_terminal_env("KITTY_WINDOW_ID"));
        assert!(is_host_terminal_env("GNOME_TERMINAL_SCREEN"));
        assert!(!is_host_terminal_env("TERM"));
        assert!(!is_host_terminal_env("PATH"));
    }
}
