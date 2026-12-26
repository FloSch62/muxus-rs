//! Source control (`server/src/source-control`): the git repositories of the folders open in
//! a window's sessions, read on the computer or the host each folder is on, and what the view
//! does to them.
//!
//! [`git_script`] writes the POSIX sh scripts and reads what they print. [`SourceControl`] runs
//! them where the folder is: fed to `sh -s` over an exec channel of the live SSH connection (or
//! over the login a system OpenSSH session shares), to the computer's own sh for local
//! sessions, and to the sh of a WSL distribution for a folder on its share. A folder a tmux
//! pane or a WSL shell is in is just a folder of that place: the caller names it.
//!
//! The routes are `Backend` methods in [`routes`].

pub mod git_script;
pub mod routes;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use futures_util::future::{Shared, join_all};
use muxus_core::js::js_trim;
use muxus_core::source_control::{
    GitFileVersion, MAX_SOURCE_CONTROL_FILE_BYTES, SourceControlAction, SourceControlActionKind,
    SourceControlActionResponse, SourceControlCommitResponse, SourceControlFileResponse,
    SourceControlStatusResponse, SourceControlTarget, is_git_file_rev, is_git_hash,
    is_git_remote_name, is_git_stash_ref,
};
use muxus_core::wsl::{WSL_SHARE, wsl_share_parts};
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::connection::manager::{ConnectionLease, SshConnectionManager};
use muxus_ssh::system_openssh::SystemOpenSshLease;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::adapters::ConnectionCommand;
use crate::error::{ApiError, ApiResult};
use crate::stats::RemoteCommand;

use git_script::{
    git_action_script, git_commit_script, git_file_script, git_status_script, parse_git_action,
    parse_git_commit, parse_git_file, parse_git_status,
};

/// A large repository on a slow disk takes a while; a host that says nothing for this long is
/// given up on.
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);
/// Staging or discarding touches files and the index, and a large tree takes a moment longer
/// than reading it.
pub const ACTION_TIMEOUT: Duration = Duration::from_secs(60);
/// What goes over the network, and a commit, whose hooks may run a whole test suite, get
/// longer. A run cut off here may still finish on the host.
pub const SLOW_ACTION_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const STATUS_MAX_BYTES: usize = 4 * 1024 * 1024;
/// A file's content plus the script's own lines before it.
const FILE_MAX_BYTES: usize = MAX_SOURCE_CONTROL_FILE_BYTES as usize + 64 * 1024;

const NO_COMMANDS: &str = "The host runs no shell commands for Muxus.";
const NO_LOCAL_GIT: &str = "git was not found on this computer.";

fn is_slow(kind: SourceControlActionKind) -> bool {
    use SourceControlActionKind as Kind;
    matches!(
        kind,
        Kind::Commit | Kind::Fetch | Kind::Pull | Kind::Push | Kind::Sync | Kind::Continue
    )
}

type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Why a script did not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    /// The host does not run commands, so it is not asked.
    Unsupported(String),
    Failed(ApiError),
}

impl From<ApiError> for RunError {
    fn from(error: ApiError) -> Self {
        RunError::Failed(error)
    }
}

impl From<RunError> for ApiError {
    /// Outside a status, a host that is not asked is a failure like any other.
    fn from(error: RunError) -> Self {
        match error {
            RunError::Unsupported(message) => ApiError::internal(message),
            RunError::Failed(error) => error,
        }
    }
}

/// What a script printed, or why it did not run.
pub type ScriptOutput = Result<Vec<u8>, RunError>;

/// Runs a script with sh and gives back its stdout, cut off at that many bytes or after the
/// time given ([`SCRIPT_TIMEOUT`] when none is).
pub type ScriptRunner =
    Arc<dyn Fn(String, usize, Option<Duration>) -> BoxFuture<ScriptOutput> + Send + Sync>;

/// Runs a script inside the WSL distribution named first.
pub type WslScriptRunner =
    Arc<dyn Fn(String, String, usize, Option<Duration>) -> BoxFuture<ScriptOutput> + Send + Sync>;

/// A live connection, held for as long as this is: dropping it lets go of the lease.
#[async_trait]
pub trait RemoteHost: Send + Sync {
    /// Whether the host has shown that it runs shell commands. Some network devices drop the
    /// whole connection when a second channel asks to run one, so only a host whose shell
    /// answered is asked.
    async fn runs_commands(&self) -> Result<bool, String>;

    /// Feed `script` to the host's sh and give back what it printed.
    async fn run_script(
        &self,
        script: &str,
        max_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, String>;
}

/// Where the scripts of connected hosts run.
#[async_trait]
pub trait SourceControlSources: Send + Sync {
    /// The live connection of `conn_id`, under a lease of its own.
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn RemoteHost>>;

    /// Whether a WSL distribution runs: reading git must not start one that was stopped.
    /// `None` when that is not known.
    async fn wsl_running(&self, _distribution: &str) -> Option<bool> {
        None
    }
}

/// Collect a stream's bytes, stopping a run that takes too long or prints too much.
async fn collect<R>(mut stream: R, max_bytes: usize, timeout: Option<Duration>) -> Vec<u8>
where
    R: AsyncRead + Unpin,
{
    let mut output: Vec<u8> = Vec::new();
    let reading = async {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    output.extend_from_slice(&chunk[..read]);
                    if output.len() >= max_bytes {
                        break;
                    }
                }
            }
        }
    };
    let _ = tokio::time::timeout(timeout.unwrap_or(SCRIPT_TIMEOUT), reading).await;
    output
}

/// `sh -s` over the live transport, so the login shell (fish, tcsh) never parses the script.
/// Dropping the stream closes the channel, which is how a run that takes too long is stopped.
pub async fn run_remote_script(
    remote: &dyn RemoteCommand,
    script: &str,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> Result<Vec<u8>, String> {
    let stdout = remote.exec("sh -s", script.as_bytes().to_vec()).await?;
    Ok(collect(stdout, max_bytes, timeout).await)
}

/// Windows has no sh of its own, but Git for Windows brings one: beside the `git.exe` found on
/// the PATH, or in its usual install folders. `env` reads a variable, `exists` tells whether a
/// file is there.
pub fn windows_git_shell(
    env: impl Fn(&str) -> Option<String>,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    let path = env("PATH").unwrap_or_default();
    for dir in path.split(';').filter(|dir| !dir.is_empty()) {
        if !exists(&win32_join(&[dir, "git.exe"])) {
            continue;
        }
        candidates.push(win32_join(&[dir, "..", "bin", "sh.exe"]));
        candidates.push(win32_join(&[dir, "..", "usr", "bin", "sh.exe"]));
        candidates.push(win32_join(&[dir, "..", "..", "bin", "sh.exe"]));
    }
    for name in ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(base) = env(name).filter(|base| !base.is_empty()) {
            candidates.push(win32_join(&[&base, "Git", "bin", "sh.exe"]));
        }
    }
    if let Some(base) = env("LOCALAPPDATA").filter(|base| !base.is_empty()) {
        candidates.push(win32_join(&[&base, "Programs", "Git", "bin", "sh.exe"]));
    }
    candidates.into_iter().find(|candidate| exists(candidate))
}

/// `path.win32.join` for a folder and what is looked for from it: `..` steps out of the last
/// part, separators become `\`.
fn win32_join(parts: &[&str]) -> String {
    let joined = parts.join("\\");
    let (prefix, rest) = match joined.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => joined.split_at(2),
        _ => ("", joined.as_str()),
    };
    let rooted = rest.starts_with(['\\', '/']);
    let mut kept: Vec<&str> = Vec::new();
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                if kept.last().is_some_and(|last| *last != "..") {
                    kept.pop();
                } else if !rooted {
                    kept.push("..");
                }
            }
            part => kept.push(part),
        }
    }
    format!(
        "{prefix}{}{}",
        if rooted { "\\" } else { "" },
        kept.join("\\")
    )
}

/// The computer's own sh, for local sessions. `None` on Windows without Git for Windows.
pub fn local_shell() -> Option<String> {
    #[cfg(windows)]
    {
        static LOOKUP: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
        LOOKUP
            .get_or_init(|| {
                windows_git_shell(
                    |name| std::env::var(name).ok(),
                    |path| std::path::Path::new(path).exists(),
                )
            })
            .clone()
    }
    #[cfg(not(windows))]
    {
        Some("sh".to_string())
    }
}

/// By full path: the name alone could be another program on the PATH.
fn wsl_executable() -> String {
    let root = std::env::var("SystemRoot")
        .ok()
        .filter(|root| !root.is_empty())
        .or_else(|| std::env::var("windir").ok().filter(|root| !root.is_empty()))
        .unwrap_or_else(|| "C:\\Windows".to_string());
    win32_join(&[&root, "System32", "wsl.exe"])
}

async fn run_script_with(
    program: &str,
    args: &[&str],
    env: Option<HashMap<String, String>>,
    script: String,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> Vec<u8> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(env) = env {
        command.env_clear().envs(env);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // A shell that does not start has printed nothing, which reads as a host that ran no script.
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
    if let Some(mut stdin) = child.stdin.take() {
        // The script is written while its output is read, so a full pipe never stalls it.
        tokio::spawn(async move {
            let _ = stdin.write_all(script.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }
    let output = match child.stdout.take() {
        Some(stdout) => collect(stdout, max_bytes, timeout).await,
        None => Vec::new(),
    };
    let _ = child.start_kill();
    let _ = child.wait().await;
    output
}

/// The variables git reads a repository from have no place in a script that names its own.
const GIT_PLACE_VARS: [&str; 3] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"];

/// Runs a script with the computer's own sh, in `env` (this process's when `None`).
pub async fn run_local_script(
    env: Option<HashMap<String, String>>,
    script: String,
    max_bytes: usize,
    timeout: Option<Duration>,
) -> ScriptOutput {
    let Some(shell) = local_shell() else {
        return Err(RunError::Unsupported(NO_LOCAL_GIT.into()));
    };
    let mut env = env.unwrap_or_else(|| std::env::vars().collect());
    for name in GIT_PLACE_VARS {
        env.remove(name);
    }
    Ok(run_script_with(&shell, &["-s"], Some(env), script, max_bytes, timeout).await)
}

/// A [`ScriptRunner`] over [`run_local_script`], in the environment `env` gives when asked.
pub fn local_script_runner<F, Fut>(env: F) -> ScriptRunner
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<HashMap<String, String>>> + Send + 'static,
{
    Arc::new(move |script, max_bytes, timeout| {
        let env = env();
        Box::pin(async move { run_local_script(env.await, script, max_bytes, timeout).await })
    })
}

/// The distribution's own git: Git for Windows refuses repositories on the WSL share as
/// another user's.
pub fn wsl_script_runner() -> WslScriptRunner {
    Arc::new(|distribution, script, max_bytes, timeout| {
        Box::pin(async move {
            Ok(run_script_with(
                &wsl_executable(),
                &["-d", &distribution, "--exec", "/bin/sh", "-s"],
                None,
                script,
                max_bytes,
                timeout,
            )
            .await)
        })
    })
}

/// Where a script runs: on the target, or in a WSL distribution of this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ScriptPlace {
    Local { distribution: Option<String> },
    Ssh { conn_id: String },
}

impl ScriptPlace {
    fn key(&self) -> String {
        match self {
            ScriptPlace::Ssh { conn_id } => format!("ssh:{conn_id}"),
            ScriptPlace::Local {
                distribution: Some(distribution),
            } => format!("wsl:{}", distribution.to_lowercase()),
            ScriptPlace::Local { distribution: None } => "local".into(),
        }
    }

    fn distribution(&self) -> Option<&str> {
        match self {
            ScriptPlace::Local { distribution } => distribution.as_deref(),
            ScriptPlace::Ssh { .. } => None,
        }
    }

    fn is_this_computer(&self) -> bool {
        matches!(self, ScriptPlace::Local { distribution: None })
    }
}

/// The place a folder of the target is in, and the folder's path there.
fn place_of(target: &SourceControlTarget, folder: &str) -> (ScriptPlace, String) {
    match target {
        SourceControlTarget::Ssh { conn_id } => (
            ScriptPlace::Ssh {
                conn_id: conn_id.clone(),
            },
            folder.to_string(),
        ),
        SourceControlTarget::Local => match wsl_share_parts(folder) {
            Some(share) => (
                ScriptPlace::Local {
                    distribution: Some(share.distribution),
                },
                share.path,
            ),
            None => (
                ScriptPlace::Local { distribution: None },
                folder.to_string(),
            ),
        },
    }
}

/// A status read in a WSL distribution, with the paths Windows knows its folders by.
/// `folders` pairs each path inside the distribution with the path the target named.
fn wsl_status_from_windows(
    status: SourceControlStatusResponse,
    distribution: &str,
    folders: &[(String, String)],
) -> SourceControlStatusResponse {
    let SourceControlStatusResponse::Ok {
        git_version,
        mut repositories,
        mut problems,
    } = status
    else {
        return status;
    };
    let folder_of = |path: &str| {
        folders
            .iter()
            .find(|(inside, _)| inside == path)
            .map_or_else(|| path.to_string(), |(_, folder)| folder.clone())
    };
    for repository in &mut repositories {
        // With `/`, as git for Windows prints a root.
        repository.root = format!("//{WSL_SHARE}/{distribution}{}", repository.root);
        for folder in &mut repository.folders {
            *folder = folder_of(folder);
        }
    }
    for problem in &mut problems {
        problem.folder = folder_of(&problem.folder);
    }
    SourceControlStatusResponse::Ok {
        git_version,
        repositories,
        problems,
    }
}

/// What an action names besides paths, checked before it reaches a shell.
fn check_action(action: &SourceControlAction) -> ApiResult<()> {
    match action {
        SourceControlAction::Push {
            remote: Some(remote),
        }
        | SourceControlAction::Commit {
            remote: Some(remote),
            ..
        } if !is_git_remote_name(remote) => Err(ApiError::bad_request("invalid remote")),
        SourceControlAction::StashApply { stash }
        | SourceControlAction::StashPop { stash }
        | SourceControlAction::StashDrop { stash }
            if !is_git_stash_ref(&stash.reference) || !is_git_hash(&stash.hash) =>
        {
            Err(ApiError::bad_request("invalid stash"))
        }
        _ => Ok(()),
    }
}

fn minutes(timeout: Duration) -> String {
    let count = (timeout.as_secs_f64() / 60.0).round() as u64;
    if count == 1 {
        "a minute".into()
    } else {
        format!("{count} minutes")
    }
}

/// The folders asked about: those that name something, each once, in the order given.
fn wanted(folders: &[String]) -> Vec<String> {
    let mut wanted: Vec<String> = Vec::new();
    for folder in folders {
        if !js_trim(folder).is_empty() && !wanted.contains(folder) {
            wanted.push(folder.clone());
        }
    }
    wanted
}

type Running = Shared<BoxFuture<Result<Arc<Vec<u8>>, RunError>>>;

/// What every reading and action of one backend shares: the readings under way, and whose turn
/// it is in each repository.
#[derive(Default)]
pub struct State {
    in_flight: Mutex<HashMap<String, Running>>,
    queues: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    wsl: WslRunning,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A place in a repository's queue, given up when dropped.
struct Turn<'a> {
    state: &'a State,
    key: String,
    queue: Arc<tokio::sync::Mutex<()>>,
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut queues = lock(&self.state.queues);
        // The map's and this one: nobody else waits.
        if Arc::strong_count(&self.queue) <= 2
            && queues
                .get(&self.key)
                .is_some_and(|queue| Arc::ptr_eq(queue, &self.queue))
        {
            queues.remove(&self.key);
        }
    }
}

/// Reads git for the source control view, and does what it asks. The same reading asked for by
/// two windows at once runs once; actions on one repository run one after the other, as git
/// would refuse a second one holding the index lock.
#[derive(Clone)]
pub struct SourceControl {
    state: Arc<State>,
    sources: Arc<dyn SourceControlSources>,
    run_local: ScriptRunner,
    run_wsl: WslScriptRunner,
}

impl SourceControl {
    /// Source control over `sources`, with the computer's own sh and wsl.exe.
    pub fn new(sources: Arc<dyn SourceControlSources>) -> Self {
        Self::with_runners(
            sources,
            local_script_runner(|| async { None }),
            wsl_script_runner(),
        )
    }

    pub fn with_runners(
        sources: Arc<dyn SourceControlSources>,
        run_local: ScriptRunner,
        run_wsl: WslScriptRunner,
    ) -> Self {
        Self {
            state: Arc::default(),
            sources,
            run_local,
            run_wsl,
        }
    }

    /// The same, sharing what is under way with every other one over `state`.
    pub fn sharing(mut self, state: Arc<State>) -> Self {
        self.state = state;
        self
    }

    /// The repositories `folders` are in. With `changes_only` just each one's changed files
    /// are read: what a count of them needs.
    pub async fn status(
        &self,
        target: &SourceControlTarget,
        folders: &[String],
        changes_only: bool,
    ) -> ApiResult<SourceControlStatusResponse> {
        let wanted = wanted(folders);
        if wanted.is_empty() {
            return Ok(SourceControlStatusResponse::empty());
        }
        // A local session can have one folder in a WSL distribution and another on a drive.
        let mut places: Vec<(ScriptPlace, Vec<(String, String)>)> = Vec::new();
        for folder in wanted {
            let (place, path) = place_of(target, &folder);
            let key = place.key();
            let at = match places.iter().position(|(known, _)| known.key() == key) {
                Some(at) => at,
                None => {
                    places.push((place, Vec::new()));
                    places.len() - 1
                }
            };
            let inside = &mut places[at].1;
            match inside.iter_mut().find(|(known, _)| *known == path) {
                Some(entry) => entry.1 = folder,
                None => inside.push((path, folder)),
            }
        }
        let read = join_all(
            places
                .iter()
                .map(|(place, folders)| self.status_in(place, folders, changes_only)),
        )
        .await
        .into_iter()
        .collect::<ApiResult<Vec<_>>>()?;
        let mut version: Option<Option<String>> = None;
        let mut all_repositories = Vec::new();
        let mut all_problems = Vec::new();
        for status in &read {
            if let SourceControlStatusResponse::Ok {
                git_version,
                repositories,
                problems,
            } = status
            {
                version.get_or_insert_with(|| git_version.clone());
                all_repositories.extend(repositories.iter().cloned());
                all_problems.extend(problems.iter().cloned());
            }
        }
        match version {
            Some(git_version) => Ok(SourceControlStatusResponse::Ok {
                git_version,
                repositories: all_repositories,
                problems: all_problems,
            }),
            None => Ok(read
                .into_iter()
                .next()
                .unwrap_or_else(SourceControlStatusResponse::empty)),
        }
    }

    /// `folders` are the paths in that place, each with the path the target knows it by.
    async fn status_in(
        &self,
        place: &ScriptPlace,
        folders: &[(String, String)],
        changes_only: bool,
    ) -> ApiResult<SourceControlStatusResponse> {
        if place.is_this_computer() && local_shell().is_none() {
            return Ok(SourceControlStatusResponse::NoGit);
        }
        let inside: Vec<String> = folders.iter().map(|(path, _)| path.clone()).collect();
        let script = git_status_script(&inside, changes_only);
        match self.run(place, script, STATUS_MAX_BYTES).await {
            Ok(output) => {
                let status = parse_git_status(&String::from_utf8_lossy(&output));
                Ok(match place.distribution() {
                    Some(distribution) => wsl_status_from_windows(status, distribution, folders),
                    None => status,
                })
            }
            Err(RunError::Unsupported(message)) => {
                Ok(SourceControlStatusResponse::Unsupported { message })
            }
            Err(RunError::Failed(error)) => Err(error),
        }
    }

    /// One version of the file at `path` in the repository at `root`.
    pub async fn file(
        &self,
        target: &SourceControlTarget,
        root: &str,
        path: &str,
        version: &GitFileVersion,
    ) -> ApiResult<SourceControlFileResponse> {
        if let GitFileVersion::Rev { rev } = version
            && !is_git_file_rev(rev)
        {
            return Err(ApiError::bad_request("invalid revision"));
        }
        let (place, root) = place_of(target, root);
        let script = git_file_script(&root, path, version);
        let output = self.run(&place, script, FILE_MAX_BYTES).await?;
        parse_git_file(&output).map_err(ApiError::internal)
    }

    /// What the commit `hash` changed, with its whole message.
    pub async fn commit(
        &self,
        target: &SourceControlTarget,
        root: &str,
        hash: &str,
    ) -> ApiResult<SourceControlCommitResponse> {
        if !is_git_hash(hash) {
            return Err(ApiError::bad_request("invalid commit"));
        }
        let (place, root) = place_of(target, root);
        let script = git_commit_script(&root, hash);
        let output = self.run(&place, script, STATUS_MAX_BYTES).await?;
        parse_git_commit(&String::from_utf8_lossy(&output), hash).map_err(ApiError::internal)
    }

    /// Does `action` in the repository at `root`, then reads `folders` again.
    pub async fn action(
        &self,
        target: &SourceControlTarget,
        root: &str,
        action: &SourceControlAction,
        folders: &[String],
    ) -> ApiResult<SourceControlActionResponse> {
        check_action(action)?;
        let (place, root) = place_of(target, root);
        if place.is_this_computer() && local_shell().is_none() {
            return Ok(SourceControlActionResponse {
                ok: false,
                output: NO_LOCAL_GIT.into(),
                status: Some(SourceControlStatusResponse::NoGit),
            });
        }
        let timeout = if is_slow(action.kind()) {
            SLOW_ACTION_TIMEOUT
        } else {
            ACTION_TIMEOUT
        };
        let in_wsl = place.distribution().is_some();
        let read_after = if in_wsl {
            vec![root.clone()]
        } else {
            wanted(folders)
        };
        let script = git_action_script(&root, action, &read_after);
        let key = format!("{}\n{root}", place.key());
        self.queued(key, async {
            match self
                .run_once(&place, script, STATUS_MAX_BYTES, Some(timeout))
                .await
            {
                Ok(output) => {
                    let mut result = parse_git_action(
                        &String::from_utf8_lossy(&output),
                        &format!(
                            "git did not finish within {}. It may still be running on the host.",
                            minutes(timeout)
                        ),
                    );
                    // The distribution knows the open folders by other paths, and not those
                    // on a drive.
                    if in_wsl {
                        result.status = Some(self.status(target, folders, false).await?);
                    }
                    Ok(result)
                }
                Err(RunError::Unsupported(message)) => Ok(SourceControlActionResponse {
                    ok: false,
                    output: message,
                    status: None,
                }),
                Err(RunError::Failed(error)) => Err(error),
            }
        })
        .await
    }

    /// Runs `job` after the ones queued for `key` before it, whether they worked or not.
    async fn queued<T>(&self, key: String, job: impl Future<Output = T>) -> T {
        let queue = lock(&self.state.queues)
            .entry(key.clone())
            .or_default()
            .clone();
        let turn = Turn {
            state: &self.state,
            key,
            queue: queue.clone(),
        };
        let held = queue.lock().await;
        let result = job.await;
        drop(held);
        drop(queue);
        drop(turn);
        result
    }

    /// One run for every reading that asks the same of the same place at the same moment.
    fn run(&self, place: &ScriptPlace, script: String, max_bytes: usize) -> Running {
        let key = format!("{}\n{max_bytes}\n{script}", place.key());
        let mut in_flight = lock(&self.state.in_flight);
        if let Some(running) = in_flight.get(&key) {
            return running.clone();
        }
        let this = self.clone();
        let place = place.clone();
        let done = key.clone();
        let pending: BoxFuture<Result<Arc<Vec<u8>>, RunError>> = Box::pin(async move {
            let output = this.run_once(&place, script, max_bytes, None).await;
            lock(&this.state.in_flight).remove(&done);
            output.map(Arc::new)
        });
        let pending = pending.shared();
        in_flight.insert(key, pending.clone());
        pending
    }

    async fn run_once(
        &self,
        place: &ScriptPlace,
        script: String,
        max_bytes: usize,
        timeout: Option<Duration>,
    ) -> ScriptOutput {
        let conn_id = match place {
            ScriptPlace::Local { distribution: None } => {
                return (self.run_local)(script, max_bytes, timeout).await;
            }
            ScriptPlace::Local {
                distribution: Some(distribution),
            } => {
                if self.sources.wsl_running(distribution).await == Some(false) {
                    return Err(RunError::Unsupported(format!(
                        "The WSL distribution “{distribution}” is stopped."
                    )));
                }
                return (self.run_wsl)(distribution.clone(), script, max_bytes, timeout).await;
            }
            ScriptPlace::Ssh { conn_id } => conn_id,
        };
        let host = self
            .sources
            .acquire(conn_id)
            .ok_or_else(|| ApiError::not_found("connection not found"))?;
        if !host.runs_commands().await.map_err(ApiError::internal)? {
            return Err(RunError::Unsupported(NO_COMMANDS.into()));
        }
        let output = host
            .run_script(&script, max_bytes, timeout)
            .await
            .map_err(ApiError::internal)?;
        Ok(output)
    }
}

/// A built-in connection, under a lease of source control's own.
struct BuiltInHost(ConnectionLease);

#[async_trait]
impl RemoteHost for BuiltInHost {
    async fn runs_commands(&self) -> Result<bool, String> {
        Ok(self.0.connection().ran_command())
    }

    async fn run_script(
        &self,
        script: &str,
        max_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, String> {
        let command = ConnectionCommand(self.0.connection().clone());
        run_remote_script(&command, script, max_bytes, timeout).await
    }
}

/// A system OpenSSH session: scripts run over the login its terminal shares.
struct SystemHost(SystemOpenSshLease);

#[async_trait]
impl RemoteHost for SystemHost {
    async fn runs_commands(&self) -> Result<bool, String> {
        self.0.connection().runs_commands().await
    }

    async fn run_script(
        &self,
        script: &str,
        _max_bytes: usize,
        timeout: Option<Duration>,
    ) -> Result<Vec<u8>, String> {
        let session = self.0.connection();
        let output = match timeout {
            Some(timeout) => session.run_script_within(script, timeout).await,
            None => session.run_script(script).await,
        };
        output.map(String::into_bytes)
    }
}

/// The live connections of a backend (`sourceControlFor`).
pub struct ConnectionSources {
    connections: SshConnectionManager,
    state: Arc<State>,
}

impl ConnectionSources {
    /// `state` remembers which WSL distributions run between one reading and the next.
    pub fn new(connections: SshConnectionManager, state: Arc<State>) -> Self {
        Self { connections, state }
    }
}

#[async_trait]
impl SourceControlSources for ConnectionSources {
    fn acquire(&self, conn_id: &str) -> Option<Box<dyn RemoteHost>> {
        if let Some(lease) = self.connections.system_sessions().acquire(conn_id) {
            return Some(Box::new(SystemHost(lease)));
        }
        let lease = self
            .connections
            .acquire(conn_id, ConnectionLeaseOwner::SourceControl)?;
        Some(Box::new(BuiltInHost(lease)))
    }

    async fn wsl_running(&self, distribution: &str) -> Option<bool> {
        self.state.wsl.is_running(distribution).await
    }
}

/// How long the list of running distributions is believed.
const RUNNING_AGE: Duration = Duration::from_millis(1500);
#[cfg(windows)]
const WSL_QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// `WSL_UTF8` is unknown to the wsl.exe Windows itself ships, which writes UTF-16.
pub fn decode_wsl_output(output: &[u8]) -> String {
    let text = if output.contains(&0) {
        let units: Vec<u16> = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(output).into_owned()
    };
    text.strip_prefix('\u{feff}').unwrap_or(&text).to_string()
}

/// The names `wsl.exe --list --running --quiet` printed, in lower case.
pub fn parse_running_distributions(output: &str) -> Vec<String> {
    output
        .split('\n')
        .map(|line| js_trim(line).to_lowercase())
        .filter(|name| !name.is_empty())
        .collect()
}

/// Which WSL distributions run, asked without starting any (`WslDistributions.isRunning`).
#[derive(Default)]
struct WslRunning {
    known: tokio::sync::Mutex<Option<(std::time::Instant, Option<Vec<String>>)>>,
}

impl WslRunning {
    /// `None` when WSL does not say: the distribution is then taken to run.
    async fn is_running(&self, distribution: &str) -> Option<bool> {
        let mut known = self.known.lock().await;
        let names = match known.as_ref() {
            Some((at, names)) if at.elapsed() < RUNNING_AGE => names.clone(),
            _ => {
                let names = running_distributions().await;
                *known = Some((std::time::Instant::now(), names.clone()));
                names
            }
        };
        names.map(|names| names.contains(&distribution.to_lowercase()))
    }
}

#[cfg(windows)]
async fn running_distributions() -> Option<Vec<String>> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = tokio::process::Command::new(wsl_executable());
    command
        .args(["--list", "--running", "--quiet"])
        .env("WSL_UTF8", "1")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .creation_flags(CREATE_NO_WINDOW);
    let output = tokio::time::timeout(WSL_QUERY_TIMEOUT, command.output())
        .await
        .ok()?
        .ok()?;
    // With nothing running it fails and says so in a sentence.
    match output.status.code()? {
        0 => Some(parse_running_distributions(&decode_wsl_output(
            &output.stdout,
        ))),
        _ => Some(Vec::new()),
    }
}

/// There is no WSL to ask off Windows.
#[cfg(not(windows))]
async fn running_distributions() -> Option<Vec<String>> {
    None
}
