//! OSC 133 shell integration for remote bash/zsh hosts: probe the login shell, install the rc
//! shims once per content hash under `~/.cache/muxus/shell-integration/<hash>` over SFTP, and
//! start the shell through them. Every other host gets a plain shell.

pub mod login_messages;
pub mod scripts;

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

use sha2::{Digest, Sha256};

use login_messages::{LastLogin, RecordsRead, login_messages_command, read_last_login};
pub use scripts::{BASH_INIT, REMOTE_ZSHRC, SHELL_PROBE, ZPROFILE, ZSHENV};

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a host that is known to answer the probe may stay silent. Such a host has not
/// started to swallow commands: the network has stalled, and the answer comes once it is back.
/// Only after this long does a shell open without integration.
pub const KNOWN_HOST_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// The native tmux control client also receives kitty graphics and OSC 8 links (`PI_DEFAULTS`).
pub const PI_DEFAULTS: [(&str, &str); 2] = [("PI_IMAGE_PROTOCOL", "kitty"), ("PI_HYPERLINKS", "1")];

/// What a terminal session says about the terminal (`TERMINAL_DEFAULTS`). Some programs look for
/// "kitty" in the terminal name to enable inline images. TERM stays separate, so hosts go on
/// using their xterm-256color entry.
pub const TERMINAL_DEFAULTS: [(&str, &str); 4] = [
    ("COLORTERM", "truecolor"),
    ("TERM_PROGRAM", "muxus-kitty"),
    PI_DEFAULTS[0],
    PI_DEFAULTS[1],
];
pub const MAX_PROBE_OUTPUT: usize = 8 * 1024;
const INSTALL_COMPLETE: &str = ".complete";

/// A content-addressed directory makes the installed scripts immutable. Once the completion
/// marker exists, future connections need only one SFTP stat instead of re-checking every parent
/// and rewriting every file over the WAN.
pub fn integration_version() -> String {
    let mut hash = Sha256::new();
    hash.update(ZSHENV);
    hash.update(ZPROFILE);
    hash.update(REMOTE_ZSHRC);
    hash.update(BASH_INIT);
    hex::encode(hash.finalize())[..12].to_string()
}

/// A login shell Muxus can integrate with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportedShell {
    pub path: String,
    pub kind: ShellKind,
    pub home: String,
    pub zdotdir: Option<String>,
    /// The user's id and the shell's `MACHTYPE`, for the last login.
    pub uid: Option<u64>,
    pub machine: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    Bash,
    Zsh,
}

/// The value of a `NAME=value` marker line (`^NAME=(…)$`, multiline).
fn marker<'a>(output: &'a str, name: &str) -> Option<&'a str> {
    output
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .find_map(|line| {
            line.strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('='))
        })
}

pub fn parse_shell_probe(output: &str) -> Option<SupportedShell> {
    let shell_path = marker(output, "__MUXUS_SHELL__")
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    if shell_path.contains('\0') {
        return None;
    }
    let name = shell_path.rsplit('/').next().unwrap_or(shell_path);
    let kind = match name {
        "bash" => ShellKind::Bash,
        "zsh" => ShellKind::Zsh,
        _ => return None,
    };
    let home = marker(output, "__MUXUS_HOME__")
        .filter(|h| h.starts_with('/'))
        .map(str::trim)?;
    if home.is_empty() || home.contains('\0') {
        return None;
    }
    let zdotdir = marker(output, "__MUXUS_ZDOTDIR__")
        .map(str::trim)
        .filter(|z| !z.is_empty());
    let uid = marker(output, "__MUXUS_UID__")
        .filter(|uid| (1..=10).contains(&uid.len()) && uid.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|uid| uid.parse().ok());
    let machine = marker(output, "__MUXUS_MACHINE__").filter(|machine| {
        !machine.is_empty()
            && machine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
    });
    Some(SupportedShell {
        path: shell_path.to_string(),
        kind,
        home: home.to_string(),
        zdotdir: zdotdir.map(str::to_string),
        uid,
        machine: machine.map(str::to_string),
    })
}

pub fn quote_shell_word(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn posix_join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if out.is_empty() {
            out.push_str(part);
        } else if out.ends_with('/') {
            out.push_str(part.trim_start_matches('/'));
        } else {
            out.push('/');
            out.push_str(part.trim_start_matches('/'));
        }
    }
    out
}

/// The exec command for an integrated shell. It first prints what sshd says at a login and
/// keeps to itself when a session has a command: the message of the day and, if it could be
/// read, the last login. `cwd` is the directory a reconnecting tab was last in; the startup files
/// change into it. Most servers drop the terminal environment requests. Export only the terminal
/// settings here, never arbitrary SendEnv or SetEnv entries.
pub fn remote_shell_command(
    shell: &SupportedShell,
    root: &str,
    cwd: Option<&str>,
    env: Option<&BTreeMap<String, String>>,
    last_login: Option<&LastLogin>,
) -> String {
    let executable = quote_shell_word(&shell.path);
    let messages = login_messages_command(last_login);
    let mut exports = match cwd {
        Some(cwd) if cwd.starts_with('/') && !cwd.contains('\0') => {
            format!("export MUXUS_RESTORE_CWD={}; ", quote_shell_word(cwd))
        }
        _ => String::new(),
    };
    for (name, fallback) in TERMINAL_DEFAULTS {
        let Some(value) = env
            .and_then(|env| env.get(name))
            .filter(|value| !value.contains('\0'))
        else {
            continue;
        };
        // Keep an existing setting on the host when supplying a default. Explicit overrides
        // from the SSH config are passed through verbatim.
        let quoted = quote_shell_word(value);
        if value == fallback {
            exports.push_str(&format!("export {name}=${{{name}-{quoted}}}; "));
        } else {
            exports.push_str(&format!("export {name}={quoted}; "));
        }
    }
    match shell.kind {
        ShellKind::Bash => format!(
            "{messages}{exports}exec {executable} --noprofile --rcfile {} -i",
            quote_shell_word(&posix_join(&[root, "bash-init.bash"]))
        ),
        ShellKind::Zsh => {
            let user_zdotdir = match &shell.zdotdir {
                Some(dir) => format!("export MUXUS_USER_ZDOTDIR={}; ", quote_shell_word(dir)),
                None => "unset MUXUS_USER_ZDOTDIR; ".to_string(),
            };
            format!(
                "{messages}{exports}{user_zdotdir}export ZDOTDIR={}; exec {executable} -l",
                quote_shell_word(&posix_join(&[root, "zsh"]))
            )
        }
    }
}

/// What a remote path is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteFileKind {
    File,
    Directory,
    Other,
}

/// The server dropped the whole SSH transport while Muxus was attempting the optional Unix
/// shell-integration setup or transitioning to its plain-shell fallback. The connection manager
/// uses this narrow signal to redial once as a plain console session; ordinary channel rejections
/// remain ordinary errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("SSH transport was lost during remote shell integration setup.")]
pub struct RemoteShellTransportLost {
    pub transport_error: Option<String>,
}

/// Failure to open a remote shell.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenShellError {
    #[error(transparent)]
    TransportLost(#[from] RemoteShellTransportLost),
    #[error("{0}")]
    Channel(String),
}

/// What opening a shell needs from the SSH connection; implemented over a live transport and by
/// test stubs.
pub trait RemoteShellHost: Send + Sync {
    type Channel: Send;
    type Sftp: RemoteShellSftp;

    /// Runs `command` without a tty and returns its output (bounded by size, and by `wait`).
    fn probe(
        &self,
        command: &str,
        wait: Duration,
    ) -> impl Future<Output = Result<ProbeAnswer, String>> + Send;
    /// The environment of the session, whose terminal settings an integrated shell exports
    /// where the server dropped the requests.
    fn env(&self) -> Option<&BTreeMap<String, String>> {
        None
    }
    /// Opens (or reuses) the connection's SFTP session.
    fn sftp(&self) -> impl Future<Output = Result<Self::Sftp, String>> + Send;
    /// Starts `command` with the session's tty, environment and X11 settings.
    fn open_exec(
        &self,
        command: &str,
    ) -> impl Future<Output = Result<Self::Channel, String>> + Send;
    /// Starts a plain login shell with the session's tty, environment and X11 settings.
    fn open_shell(&self) -> impl Future<Output = Result<Self::Channel, String>> + Send;
    /// Whether the transport has been lost since the attempt began, and why.
    fn transport_lost(&self) -> Option<Option<String>>;
}

/// What a probe printed, and whether the wait for it ran out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbeAnswer {
    pub output: String,
    pub timed_out: bool,
}

/// The SFTP operations the install uses.
pub trait RemoteShellSftp: Send + Sync {
    /// The size of the file at `path` and what it holds at two places, each an offset and a
    /// length, asked for at once. Only the last login is read with it.
    fn read_records(
        &self,
        _path: &str,
        _first: (u64, u32),
        _second: (u64, u32),
    ) -> impl Future<Output = Result<RecordsRead, String>> + Send {
        async { Err("reading is not supported".to_string()) }
    }
    fn stat(&self, path: &str) -> impl Future<Output = Result<RemoteFileKind, String>> + Send;
    fn mkdir(&self, path: &str, mode: u32) -> impl Future<Output = Result<(), String>> + Send;
    fn write_file(
        &self,
        path: &str,
        content: &str,
        mode: u32,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

/// What the shell probe learned about one transport, shared by its shells (`ShellProbeMemo`).
#[derive(Debug, Default)]
pub struct ShellProbeMemo {
    /// The server ran the probe, so it runs commands at all.
    ran_command: std::sync::atomic::AtomicBool,
    /// It answered the probe's exec with failure. Nokia SR OS then holds that channel's slot
    /// until the connection closes, so later shells on the transport skip the probe instead of
    /// spending another slot on it.
    exec_refused: std::sync::atomic::AtomicBool,
    /// The host answered the probe, on this connection or on an earlier one, so its silence is
    /// waited out as a stalled network. Cleared when the host stays silent through that wait
    /// as well.
    known_to_answer: std::sync::atomic::AtomicBool,
    /// Its whole answer; the inner `None` is a shell Muxus does not integrate. A login keeps its
    /// shell and home as long as the connection lasts, so later shells go by it instead of
    /// probing again.
    shell: Mutex<Option<Option<SupportedShell>>>,
}

impl ShellProbeMemo {
    /// The memo of a new connection to a host that answered the probe on an earlier one, or
    /// did not.
    pub fn known_to_answer_from(known: bool) -> Self {
        let memo = Self::default();
        memo.known_to_answer
            .store(known, std::sync::atomic::Ordering::SeqCst);
        memo
    }

    pub fn known_to_answer(&self) -> bool {
        self.known_to_answer
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The shell the probe found, once it answered in full.
    pub fn shell(&self) -> Option<Option<SupportedShell>> {
        self.shell.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Something else ran a command on the transport (`noteRanCommand`).
    pub fn note_ran_command(&self) {
        self.ran_command
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn ran_command(&self) -> bool {
        self.ran_command.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn exec_refused(&self) -> bool {
        self.exec_refused.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The error a server's failure answer to an exec request becomes.
fn is_exec_rejection(message: &str) -> bool {
    message.contains("Unable to exec")
}

fn is_disconnected_error(message: &str) -> bool {
    message.starts_with("Not connected")
        || message.starts_with("Connection lost")
        || message.contains("Disconnected")
}

/// Open a remote shell, adding OSC 133 integration for supported zsh/bash hosts and falling back
/// to a normal shell everywhere else. Transport-loss observation spans both phases: some console
/// servers close the probe channel first and only disconnect the SSH transport while the plain
/// shell opens. `memo` remembers per transport whether the server runs commands at all.
pub async fn open_remote_shell<H: RemoteShellHost>(
    host: &H,
    cwd: Option<&str>,
    memo: Option<&ShellProbeMemo>,
) -> Result<H::Channel, OpenShellError> {
    let integrated = if memo.is_some_and(ShellProbeMemo::exec_refused) {
        None
    } else {
        try_open_integrated_remote_shell(host, cwd, memo).await
    };
    if let Some(channel) = integrated {
        return Ok(channel);
    }
    if let Some(error) = host.transport_lost() {
        return Err(RemoteShellTransportLost {
            transport_error: error,
        }
        .into());
    }
    match host.open_shell().await {
        Ok(channel) => Ok(channel),
        Err(error) => {
            if let Some(transport_error) = host.transport_lost() {
                return Err(RemoteShellTransportLost {
                    transport_error: transport_error.or(Some(error)),
                }
                .into());
            }
            if is_disconnected_error(&error) {
                return Err(RemoteShellTransportLost {
                    transport_error: Some(error),
                }
                .into());
            }
            Err(OpenShellError::Channel(error))
        }
    }
}

async fn try_open_integrated_remote_shell<H: RemoteShellHost>(
    host: &H,
    cwd: Option<&str>,
    memo: Option<&ShellProbeMemo>,
) -> Option<H::Channel> {
    // Do not speculatively open SFTP against console appliances. Many expose only a plain shell
    // channel and some disconnect the whole transport when an unsupported subsystem is
    // requested.
    let shell = match memo.and_then(ShellProbeMemo::shell) {
        Some(known) => known,
        None => probe_shell(host, memo).await,
    }?;
    let sftp = host.sftp().await.ok()?;
    // The last login has to be read before the terminal session opens, which is when sshd
    // records this one in its place.
    let (root, last_login) = tokio::join!(
        install_integration(&sftp, &shell),
        read_last_login(&sftp, shell.uid, shell.machine.as_deref()),
    );
    let command = remote_shell_command(&shell, &root.ok()?, cwd, host.env(), last_login.as_ref());
    host.open_exec(&command).await.ok()
}

async fn probe_shell<H: RemoteShellHost>(
    host: &H,
    memo: Option<&ShellProbeMemo>,
) -> Option<SupportedShell> {
    use std::sync::atomic::Ordering::SeqCst;
    let wait = if memo.is_some_and(ShellProbeMemo::known_to_answer) {
        KNOWN_HOST_PROBE_TIMEOUT
    } else {
        PROBE_TIMEOUT
    };
    let answer = match host.probe(SHELL_PROBE, wait).await {
        Ok(answer) => answer,
        Err(error) => {
            if let Some(memo) = memo
                && is_exec_rejection(&error)
            {
                memo.exec_refused.store(true, SeqCst);
            }
            return None;
        }
    };
    let shell = parse_shell_probe(&answer.output);
    if let Some(memo) = memo {
        // Silent through the longer wait too: whatever it was, it answers no more.
        if answer.timed_out {
            memo.known_to_answer.store(false, SeqCst);
        }
        // Any shell printed the marker, even one Muxus does not integrate.
        if marker(&answer.output, "__MUXUS_SHELL__").is_some() {
            memo.ran_command.store(true, SeqCst);
            memo.known_to_answer.store(true, SeqCst);
            // The probe's last line, so nothing of the answer is missing.
            if marker(&answer.output, "__MUXUS_MACHINE__").is_some() {
                *memo.shell.lock().unwrap_or_else(|e| e.into_inner()) = Some(shell.clone());
            }
        }
    }
    shell
}

async fn install_integration<S: RemoteShellSftp>(
    sftp: &S,
    shell: &SupportedShell,
) -> Result<String, String> {
    let version = integration_version();
    let root = posix_join(&[
        &shell.home,
        ".cache",
        "muxus",
        "shell-integration",
        &version,
    ]);
    let complete_path = posix_join(&[&root, INSTALL_COMPLETE]);
    if sftp.stat(&complete_path).await == Ok(RemoteFileKind::File) {
        return Ok(root);
    }
    let zsh_dir = posix_join(&[&root, "zsh"]);
    let directories: Vec<&str> = match shell.kind {
        ShellKind::Zsh => vec![&root, &zsh_dir],
        ShellKind::Bash => vec![&root],
    };
    for directory in directories {
        ensure_directory(sftp, directory).await?;
    }
    let files: Vec<(String, &str)> = match shell.kind {
        ShellKind::Zsh => vec![
            (posix_join(&[&root, "zsh", ".zshenv"]), ZSHENV),
            (posix_join(&[&root, "zsh", ".zprofile"]), ZPROFILE),
            (posix_join(&[&root, "zsh", ".zshrc"]), REMOTE_ZSHRC),
        ],
        ShellKind::Bash => vec![(posix_join(&[&root, "bash-init.bash"]), BASH_INIT)],
    };
    for (path, content) in &files {
        sftp.write_file(path, content, 0o600).await?;
    }
    // Written last so interrupted installs are repaired on the next attempt.
    sftp.write_file(&complete_path, &version, 0o600).await?;
    Ok(root)
}

async fn ensure_directory<S: RemoteShellSftp>(sftp: &S, directory: &str) -> Result<(), String> {
    let mut current = String::from("/");
    for part in directory.split('/').filter(|p| !p.is_empty() && *p != ".") {
        current = posix_join(&[&current, part]);
        match sftp.stat(&current).await {
            Ok(RemoteFileKind::Directory) => continue,
            Ok(_) => return Err(format!("{current} is not a directory")),
            Err(_) => {}
        }
        if let Err(error) = sftp.mkdir(&current, 0o700).await {
            // Another terminal may have created it between stat and mkdir.
            if sftp.stat(&current).await != Ok(RemoteFileKind::Directory) {
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
