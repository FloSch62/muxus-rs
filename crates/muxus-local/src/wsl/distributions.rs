//! Starting, stopping and entering the WSL distributions of this computer, and what keeps one
//! running (`server/src/local/wsl.ts`, from `WslTools` on).
//!
//! Everything that decides is here and runs on any system: the tests give it a `wsl.exe` of
//! their own. What starts the real one is in [`super::system`]. The calls block, as
//! `wsl.exe` does: a caller on an async runtime takes them off its threads.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use muxus_core::api::WslDistribution;
use muxus_core::js::{is_js_whitespace, js_trim, utf16_prefix};
use muxus_core::platform::{Platform, env_var, set_env_var};
use muxus_core::wsl::WslLaunch;
use regex::Regex;

/// A cold start boots a virtual machine and, often, systemd in it.
pub const START_TIMEOUT: Duration = Duration::from_secs(90);
/// How long `wsl.exe` may take to answer a question about WSL itself.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// How much of what `wsl.exe` prints is read.
pub const MAX_WSL_OUTPUT: usize = 64 * 1024;

/// How a `wsl.exe` command ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslCommandResult {
    /// `None` when it was stopped for taking too long, or could not be run.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// What a `wsl.exe` command is given beside its arguments.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslCommandOptions {
    /// Written to its standard input, which is then closed.
    pub input: String,
    /// Variables added to this process's environment.
    pub env: Vec<(String, String)>,
    /// `None` is [`QUERY_TIMEOUT`].
    pub timeout: Option<Duration>,
}

/// A process that keeps a distribution running until it is released.
pub trait WslKeeper: Send + Sync {
    fn release(&self);
    /// `listener` is called once, when the process has ended or could not be started: at once
    /// where that has already happened.
    fn on_exit(&self, listener: Box<dyn FnOnce() + Send>);
}

/// What Muxus asks of WSL itself, apart from the terminals it opens.
pub trait WslTools: Send + Sync {
    fn run(&self, args: &[String], options: WslCommandOptions) -> WslCommandResult;
    /// Keep a distribution running for as long as Muxus does, or until the keeper is released.
    fn hold(&self, distribution: &str) -> Arc<dyn WslKeeper>;
    /// Run a one-line `sh` script in a distribution that keeps it running for as long as the
    /// script runs, whether or not Muxus is still there.
    fn watch(&self, distribution: &str, script: &str) -> Arc<dyn WslKeeper>;
}

/// `path.win32.join` for a folder and the names below it.
fn windows_join(folder: &str, names: &[&str]) -> String {
    let mut path = String::with_capacity(folder.len() + 24);
    for part in std::iter::once(folder).chain(names.iter().copied()) {
        for name in part.split(['\\', '/']).filter(|name| !name.is_empty()) {
            if !path.is_empty() {
                path.push('\\');
            }
            path.push_str(name);
        }
    }
    path
}

/// The Windows folder, as the environment names it. `or_empty` is JavaScript's `||`, which
/// passes over a variable that is set to nothing; without it an empty one counts (`??`).
fn windows_folder(env: &HashMap<String, String>, or_empty: bool) -> &str {
    ["SystemRoot", "windir"]
        .into_iter()
        .filter_map(|name| env_var(env, name, Platform::Windows))
        .map(String::as_str)
        .find(|folder| !or_empty || !folder.is_empty())
        .unwrap_or(r"C:\Windows")
}

/// By full path: the name alone could be another program on the PATH.
pub fn wsl_executable(env: &HashMap<String, String>) -> String {
    windows_join(windows_folder(env, true), &["System32", "wsl.exe"])
}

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
    match text.strip_prefix('\u{feff}') {
        Some(rest) => rest.to_string(),
        None => text,
    }
}

/// How often the watcher looks, in seconds, and how many looks in a row must find nothing.
const WATCH_SECONDS: u32 = 15;
const WATCH_EMPTY_LOOKS: u32 = 2;

/// The variable a watcher's script travels in, past the command line of cmd.exe.
const WATCH_SCRIPT_VARIABLE: &str = "MUXUS_WSL_WATCH";

/// The names WSL registers a distribution under: nothing cmd.exe reads as anything else.
static PLAIN_DISTRIBUTION_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._-]+$").expect("valid regex"));

/// The program a watcher is started as ([`wsl_watch_launch`]). It is started hidden, with no
/// input and nothing read of its output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslWatchLaunch {
    pub file: String,
    pub args: Vec<String>,
    /// The arguments are the command line as written, not quoted again
    /// (`windowsVerbatimArguments`).
    pub verbatim: bool,
    /// The whole environment of the program; `None` is this process's.
    pub env: Option<HashMap<String, String>>,
}

/// How a watcher is started so that it outlives Muxus without a window.
///
/// A wsl.exe without a console makes one of its own, which Windows shows as an empty terminal
/// window for as long as the watcher stays. So cmd.exe is started instead, hidden, and
/// wsl.exe by it: that one shares the hidden console, and is no child of Muxus, so it stays
/// when Muxus and cmd.exe are gone. The script travels in the environment, which WSLENV hands
/// on to the distribution, since cmd.exe would read its quotes and its pipes as its own.
///
/// A distribution whose name cmd.exe could misread is watched by a plain wsl.exe, hidden as
/// well.
pub fn wsl_watch_launch(
    distribution: &str,
    script: &str,
    env: &HashMap<String, String>,
) -> WslWatchLaunch {
    let wsl = wsl_executable(env);
    if !PLAIN_DISTRIBUTION_NAME.is_match(distribution) || wsl.contains('"') || wsl.contains('%') {
        return WslWatchLaunch {
            file: wsl,
            args: [
                "-d",
                distribution,
                "--cd",
                "~",
                "--exec",
                "/bin/sh",
                "-c",
                script,
            ]
            .map(str::to_string)
            .to_vec(),
            verbatim: false,
            env: None,
        };
    }
    let line = format!(
        r#""{wsl}" -d {distribution} --cd ~ --exec /bin/sh -c "eval \"${WATCH_SCRIPT_VARIABLE}\"""#
    );
    let mut env = env.clone();
    let shared = env_var(&env, "WSLENV", Platform::Windows)
        .filter(|shared| !shared.is_empty())
        .map(|shared| format!("{shared}:{WATCH_SCRIPT_VARIABLE}/u"))
        .unwrap_or_else(|| format!("{WATCH_SCRIPT_VARIABLE}/u"));
    set_env_var(
        &mut env,
        WATCH_SCRIPT_VARIABLE.to_string(),
        script.to_string(),
        Platform::Windows,
    );
    set_env_var(&mut env, "WSLENV".to_string(), shared, Platform::Windows);
    WslWatchLaunch {
        file: windows_join(windows_folder(&env, false), &["System32", "cmd.exe"]),
        // /s: what is between the outer quotes is the command line, as written.
        args: vec![
            "/d".to_string(),
            "/s".to_string(),
            "/c".to_string(),
            format!("\"{line}\""),
        ],
        verbatim: true,
        env: Some(env),
    }
}

/// The script of the watcher that keeps a distribution running for its sessions
/// (`WSL_SESSION_WATCH`). `tool_path` is the line of `sh` that says where a host's tools are
/// looked for beyond its PATH (`HOST_TOOL_PATH`), which whoever runs the probes knows.
///
/// It stays for as long as Rex or tmux keeps a session in the distribution, and leaves soon
/// after the last one ended. WSL stops a distribution once nothing that Windows started runs
/// in it. It keeps one with a tmux server running, but not one whose Rex server systemd
/// started, so without this a Rex session would end seconds after the last window on it
/// closed.
///
/// One watcher is enough however many Muxus ask for one: the others leave at once. Asking Rex
/// could start a server that is not running, where systemd starts it for whoever connects, so
/// Rex is only asked while a server runs.
pub fn wsl_session_watch(tool_path: &str) -> String {
    [
        format!("{tool_path}; export PATH"),
        // The folder a session is given can be gone again once its last login ended: then /tmp,
        // and where no lock can be had, without one. A second watcher only looks as well.
        r#"if command -v flock >/dev/null 2>&1; then for d in "${XDG_RUNTIME_DIR:-}" /tmp; do f="$d/muxus-sessions-$(id -u).lock""#.to_string(),
        r#"if [ -n "$d" ] && (: >>"$f") 2>/dev/null; then exec 9>>"$f"; flock -n 9 || exit 0; break; fi; done; fi"#.to_string(),
        "empty=0".to_string(),
        format!(
            r#"while [ "$empty" -lt {WATCH_EMPTY_LOOKS} ]; do sleep {WATCH_SECONDS} 9>&-; kept=0"#
        ),
        "if tmux list-sessions >/dev/null 2>&1 9>&-; then kept=1; fi".to_string(),
        // Written so that the pattern does not find this script itself.
        r#"if [ "$kept" = 0 ] && { ! command -v pgrep >/dev/null 2>&1 || pgrep -u "$(id -u)" -f "rex server ru[n]" >/dev/null 2>&1; }"#.to_string(),
        r#"then if rex --autostart=false --color never ls --json 2>/dev/null 9>&- | tr -d ' \n\t' | grep -q '"sessions":\[[^]]'; then kept=1; fi; fi"#.to_string(),
        r#"if [ "$kept" = 1 ]; then empty=0; else empty=$((empty+1)); fi; done"#.to_string(),
    ]
    .join("; ")
}

/// A watcher that left this soon found another one already there.
const WATCH_SETTLE: Duration = Duration::from_secs(5);
/// How long a distribution another watcher keeps is not given one of this Muxus.
const WATCH_RETRY: Duration = Duration::from_secs(60);
/// Which distributions run is asked this often at most: every list and every reading asks.
const RUNNING_AGE: Duration = Duration::from_millis(1500);

/// WSL's own name for a failure. Its messages are in the language of Windows, these are not.
static WSL_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u:\bWsl/[\w/]+)").expect("valid regex"));

/// Runs of white space as one space, without those at the ends, and no longer than 500
/// UTF-16 units: what `wsl.exe` or a program in a distribution said, as one line of a message.
pub fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    let mut spaced = false;
    for ch in text.chars() {
        if is_js_whitespace(ch) {
            spaced = true;
            continue;
        }
        if spaced && !line.is_empty() {
            line.push(' ');
        }
        spaced = false;
        line.push(ch);
    }
    utf16_prefix(&line, 500).to_string()
}

/// What a failure to start a distribution means, and what to do about it.
pub fn wsl_failure_message(output: &str, distribution: Option<&str>) -> String {
    let code = WSL_ERROR.find(output).map(|found| found.as_str());
    let reason = code.and_then(|code| code.rsplit('/').next());
    let name = match distribution.filter(|name| !name.is_empty()) {
        Some(name) => format!("“{name}”"),
        None => "the default distribution".to_string(),
    };
    let code = code.unwrap_or_default();
    match reason {
        Some("WSL_E_DISTRO_NOT_FOUND") => {
            format!("WSL has no distribution named {name}. It may have been renamed or removed.")
        }
        Some("WSL_E_DEFAULT_DISTRO_NOT_FOUND") => {
            "WSL has no distribution installed. Run \"wsl --install\" in PowerShell to install one."
                .to_string()
        }
        Some("WSL_E_USER_NOT_FOUND") => {
            format!("The user this shell starts as does not exist in {name}.")
        }
        Some(
            "WSL_E_WSL_OPTIONAL_COMPONENT_REQUIRED"
            | "WSL_E_VIRTUAL_MACHINE_PLATFORM_REQUIRED"
            | "HCS_E_HYPERV_NOT_INSTALLED"
            | "HCS_E_SERVICE_NOT_AVAILABLE",
        ) => format!(
            "Windows cannot run WSL yet. Run \"wsl --install --no-distribution\" as administrator, restart, and check that virtualization is on in the firmware. ({code})"
        ),
        Some("ERROR_SHARING_VIOLATION") => format!(
            "The disk of {name} is in use by another program. Close it, or run \"wsl --shutdown\", and try again. ({code})"
        ),
        _ => {
            let message = one_line(output);
            if message.is_empty() {
                format!("WSL could not start {name}.")
            } else {
                format!("WSL could not start {name}: {message}")
            }
        }
    }
}

/// Where a terminal in a distribution starts, and what its shell can be given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslSession {
    pub distribution: String,
    pub home: String,
    pub cwd: String,
    /// Environment that has its login shell report its folder and commands, in the order it
    /// is handed on.
    pub integration: Vec<(String, String)>,
}

const PROBE_MARK: &str = "muxus:";
const PROBE_SCRIPT: &str = r#"printf 'muxus:%s\n' "$WSL_DISTRO_NAME" "$HOME" "$PWD" "$SHELL"
if [ -r "$MUXUS_SHIM/.zprofile" ]; then printf 'muxus:shim\n'; fi
"#;

/// Bash takes its prompt hook from the environment, so its startup files stay as they are.
/// One that sets PROMPT_COMMAND itself wins, and reports nothing.
const BASH_INTEGRATION: [(&str, &str); 2] = [
    (
        "PROMPT_COMMAND",
        r#"__muxus_status=$?; __muxus_cwd=${PWD//\\/\\\\}; __muxus_cwd=${__muxus_cwd//;/\\x3b}; printf '\e]133;D;%s\a\e]133;P;Cwd=%s\a\e]133;A\a' "$__muxus_status" "$__muxus_cwd""#,
    ),
    ("PS0", r"\[\e]133;C\a\]"),
];

/// Variables that tell programs what the terminal can do.
const TERMINAL_VARIABLES: [&str; 4] = [
    "COLORTERM",
    "TERM_PROGRAM",
    "PI_IMAGE_PROTOCOL",
    "PI_HYPERLINKS",
];

/// The variable a `WSLENV` entry shares, without what says how.
fn shared_name(entry: &str) -> &str {
    entry.split('/').next().unwrap_or(entry)
}

/// The environment of a terminal in WSL. A distribution sees only the Windows variables that
/// WSLENV names, so without this its programs would find a terminal without true color or
/// images.
pub fn wsl_terminal_environment(
    mut env: HashMap<String, String>,
    session: Option<&WslSession>,
    platform: Platform,
) -> HashMap<String, String> {
    let integration: &[(String, String)] = session.map_or(&[], |session| &session.integration);
    let shared: Vec<String> = TERMINAL_VARIABLES
        .iter()
        .filter(|name| env_var(&env, name, platform).is_some())
        .map(|name| (*name).to_string())
        // `p` rewrites a Windows path to where the distribution sees it.
        .chain(integration.iter().map(|(name, _)| {
            if name == "ZDOTDIR" {
                format!("{name}/p")
            } else {
                name.clone()
            }
        }))
        .collect();
    let names: HashSet<&str> = shared.iter().map(|entry| shared_name(entry)).collect();
    let existing: Vec<String> = env_var(&env, "WSLENV", platform)
        .map(String::as_str)
        .unwrap_or_default()
        .split(':')
        .filter(|entry| !entry.is_empty() && !names.contains(shared_name(entry)))
        .map(str::to_string)
        .collect();
    let wslenv = existing
        .iter()
        .chain(&shared)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(":");
    for (name, value) in integration {
        set_env_var(&mut env, name.clone(), value.clone(), platform);
    }
    set_env_var(&mut env, "WSLENV".to_string(), wslenv, platform);
    env
}

fn login_shell_integration(shell: Option<&str>, zsh_shim: Option<&str>) -> Vec<(String, String)> {
    let name = shell
        .unwrap_or_default()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    match (name, zsh_shim) {
        ("bash", _) => BASH_INTEGRATION
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
        // Without the shim zsh would start with none of the user's files, so it is only
        // pointed there when the distribution can read it.
        ("zsh", Some(shim)) if !shim.is_empty() => {
            vec![("ZDOTDIR".to_string(), shim.to_string())]
        }
        _ => Vec::new(),
    }
}

/// The installed distributions, as the registry lists them.
pub type InstalledDistributions = dyn Fn() -> Vec<WslDistribution> + Send + Sync;
/// Where the shell integration files of this computer are; `None` where there are none.
pub type ShimFolder = dyn Fn() -> Option<PathBuf> + Send + Sync;
/// The time since some moment that stays the same, as a clock that only goes on tells it.
pub type WslClock = dyn Fn() -> Duration + Send + Sync;

/// What [`WslDistributions`] is made of. Tests give it a WSL of their own.
#[derive(Clone)]
pub struct WslDistributionsOptions {
    pub tools: Arc<dyn WslTools>,
    pub installed: Arc<InstalledDistributions>,
    pub shim_folder: Arc<ShimFolder>,
    /// The script a session watcher runs ([`wsl_session_watch`]).
    pub watch_script: String,
    /// `None` is the computer's own.
    pub clock: Option<Arc<WslClock>>,
}

/// Which distributions run, as far as WSL said: their names in lower case.
type Running = Option<HashSet<String>>;

struct RunningNow {
    at: Duration,
    /// Read by the first who asks; whoever asks meanwhile waits for that reading.
    names: Arc<OnceLock<Running>>,
}

#[derive(Default)]
struct State {
    /// What keeps each distribution the person started, with a number that tells one keeper
    /// from the next of the same distribution.
    keepers: HashMap<String, (u64, Arc<dyn WslKeeper>)>,
    /// The watchers of this Muxus, by distribution: each stays while sessions do.
    watchers: HashMap<String, (u64, Arc<dyn WslKeeper>)>,
    /// Until when a distribution that another watcher keeps gets none from here.
    watched_elsewhere: HashMap<String, Duration>,
    /// How many Rex and tmux sessions each distribution had when it was last read.
    sessions: HashMap<String, u32>,
    /// How many terminals of Muxus are open in each distribution.
    uses: HashMap<String, usize>,
    running_now: Option<RunningNow>,
    made: u64,
}

struct Inner {
    tools: Arc<dyn WslTools>,
    installed: Arc<InstalledDistributions>,
    shim_folder: Arc<ShimFolder>,
    watch_script: String,
    clock: Arc<WslClock>,
    state: Mutex<State>,
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A terminal of Muxus open in a distribution ([`WslDistributions::use_distribution`]): until
/// it is released, or dropped.
pub struct WslUse {
    inner: Weak<Inner>,
    key: String,
    released: AtomicBool,
}

impl WslUse {
    /// Releasing twice releases once.
    pub fn release(&self) {
        if self.released.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(inner) = self.inner.upgrade() else {
            return;
        };
        let mut state = inner.state();
        match state.uses.get_mut(&self.key) {
            Some(left) if *left > 1 => *left -= 1,
            _ => {
                state.uses.remove(&self.key);
            }
        }
    }
}

impl Drop for WslUse {
    fn drop(&mut self) {
        self.release();
    }
}

/// Starting, stopping and entering the distributions of this computer. Cheap to clone; every
/// clone is the same one.
#[derive(Clone)]
pub struct WslDistributions {
    inner: Arc<Inner>,
}

impl WslDistributions {
    pub fn new(options: WslDistributionsOptions) -> Self {
        let clock = options.clock.unwrap_or_else(|| {
            let started = Instant::now();
            Arc::new(move || started.elapsed())
        });
        Self {
            inner: Arc::new(Inner {
                tools: options.tools,
                installed: options.installed,
                shim_folder: options.shim_folder,
                watch_script: options.watch_script,
                clock,
                state: Mutex::new(State::default()),
            }),
        }
    }

    fn now(&self) -> Duration {
        (self.inner.clock)()
    }

    /// The installed distributions, and which of them are running.
    pub fn list(&self) -> Vec<WslDistribution> {
        let distributions = (self.inner.installed)();
        if distributions.is_empty() {
            return Vec::new();
        }
        let running = self.running();
        let mut state = self.inner.state();
        distributions
            .into_iter()
            .map(|distribution| {
                let key = distribution.name.to_lowercase();
                // Nothing outlives a distribution that stopped.
                if running.as_ref().is_some_and(|names| !names.contains(&key)) {
                    state.sessions.remove(&key);
                }
                let sessions = state.sessions.get(&key).copied().unwrap_or(0);
                WslDistribution {
                    running: running.as_ref().map(|names| names.contains(&key)),
                    kept: state.keepers.contains_key(&key).then_some(true),
                    sessions: (sessions > 0).then_some(sessions),
                    ..distribution
                }
            })
            .collect()
    }

    /// The name WSL registered a distribution under, or that of the default one when none is
    /// asked for. Fails for a name WSL does not know.
    pub fn resolve(&self, name: Option<&str>) -> Result<String, String> {
        if let Some(name) = name.filter(|name| !name.is_empty()) {
            return self.known(name);
        }
        let installed = (self.inner.installed)();
        installed
            .iter()
            .find(|distribution| distribution.is_default)
            .or_else(|| installed.first())
            .map(|found| found.name.clone())
            .ok_or_else(|| wsl_failure_message("Wsl/Service/WSL_E_DEFAULT_DISTRO_NOT_FOUND", None))
    }

    /// A terminal of Muxus is open in a distribution until what this returns is released.
    /// While one is, the distribution runs anyway, and what it keeps is read as often as
    /// anyone asks.
    pub fn use_distribution(&self, name: &str) -> WslUse {
        let key = name.to_lowercase();
        *self.inner.state().uses.entry(key.clone()).or_insert(0) += 1;
        WslUse {
            inner: Arc::downgrade(&self.inner),
            key,
            released: AtomicBool::new(false),
        }
    }

    /// Whether something of Muxus keeps a distribution running: a terminal in it, the
    /// person's wish, or sessions in it. Every command run in a distribution puts off the
    /// moment WSL stops it, so one that nothing of Muxus keeps is asked seldom and briefly,
    /// and stops when its time comes.
    pub fn held(&self, name: &str) -> bool {
        let key = name.to_lowercase();
        let state = self.inner.state();
        state.keepers.contains_key(&key)
            || state.uses.contains_key(&key)
            || state.sessions.get(&key).copied().unwrap_or(0) > 0
    }

    /// What a reading of a distribution found: how many sessions Rex and tmux keep in it.
    /// While there are any, a watcher keeps the distribution running, also after Muxus is
    /// closed: the sessions are meant to outlive it.
    pub fn note_sessions(&self, name: &str, count: u32) {
        let key = name.to_lowercase();
        let mut state = self.inner.state();
        if count == 0 {
            state.sessions.remove(&key);
            return;
        }
        state.sessions.insert(key.clone(), count);
        let started = self.now();
        if state.watchers.contains_key(&key)
            || state
                .watched_elsewhere
                .get(&key)
                .is_some_and(|until| *until > started)
        {
            return;
        }
        let watcher = self.inner.tools.watch(name, &self.inner.watch_script);
        state.made += 1;
        let made = state.made;
        state.watchers.insert(key.clone(), (made, watcher.clone()));
        // Outside the lock: a watcher that has left already says so at once.
        drop(state);
        let inner = Arc::downgrade(&self.inner);
        watcher.on_exit(Box::new(move || {
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let mut state = inner.state();
            if state.watchers.get(&key).map(|(made, _)| *made) != Some(made) {
                return;
            }
            state.watchers.remove(&key);
            let now = (inner.clock)();
            if now.saturating_sub(started) < WATCH_SETTLE {
                state.watched_elsewhere.insert(key, now + WATCH_RETRY);
            }
        }));
    }

    /// Whether it runs, without starting it; assumed when WSL does not say.
    pub fn is_running(&self, name: &str) -> bool {
        self.running()
            .is_none_or(|names| names.contains(&name.to_lowercase()))
    }

    /// A session was just started in a distribution, by Muxus: there is at least one now.
    pub fn session_started(&self, name: &str) {
        let known = self
            .inner
            .state()
            .sessions
            .get(&name.to_lowercase())
            .copied()
            .unwrap_or(0);
        self.note_sessions(name, known.max(1));
    }

    /// The names of the running ones in lower case; `None` when WSL did not answer.
    fn running(&self) -> Running {
        let reading = {
            let mut state = self.inner.state();
            let now = self.now();
            match &state.running_now {
                Some(last) if now.saturating_sub(last.at) < RUNNING_AGE => last.names.clone(),
                _ => {
                    let names = Arc::new(OnceLock::new());
                    state.running_now = Some(RunningNow {
                        at: now,
                        names: names.clone(),
                    });
                    names
                }
            }
        };
        reading
            .get_or_init(|| {
                let args = ["--list", "--running", "--quiet"].map(str::to_string);
                let result = self.inner.tools.run(&args, WslCommandOptions::default());
                match result.code {
                    None => None,
                    // With nothing running it fails and says so in a sentence.
                    Some(code) if code != 0 => Some(HashSet::new()),
                    Some(_) => Some(
                        result
                            .stdout
                            .split('\n')
                            .map(|line| js_trim(line).to_lowercase())
                            .filter(|name| !name.is_empty())
                            .collect(),
                    ),
                }
            })
            .clone()
    }

    /// Start what a shell launch enters and ask where it lands. Fails with a reason when WSL
    /// cannot start it; `None` when it did start but said nothing useful, where the terminal
    /// can be opened all the same.
    pub fn prepare(&self, launch: &WslLaunch) -> Result<Option<WslSession>, String> {
        let shim = (self.inner.shim_folder)()
            .map(|root| root.join("zsh").to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut args = launch.options.clone();
        args.extend(["--exec", "/bin/sh", "-s"].map(str::to_string));
        let env = if shim.is_empty() {
            Vec::new()
        } else {
            vec![
                ("MUXUS_SHIM".to_string(), shim.clone()),
                ("WSLENV".to_string(), "MUXUS_SHIM/p".to_string()),
            ]
        };
        let result = self.inner.tools.run(
            &args,
            WslCommandOptions {
                input: PROBE_SCRIPT.to_string(),
                env,
                timeout: Some(START_TIMEOUT),
            },
        );
        if result.code != Some(0) {
            let output = format!("{}\n{}", result.stdout, result.stderr);
            if WSL_ERROR.is_match(&output) {
                return Err(wsl_failure_message(&output, launch.distribution.as_deref()));
            }
            return Ok(None);
        }
        self.inner.state().running_now = None;
        let mut said = result
            .stdout
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .filter_map(|line| line.strip_prefix(PROBE_MARK));
        let (distribution, home, cwd) = (said.next(), said.next(), said.next());
        let (shell, reads_shim) = (said.next(), said.next());
        let (Some(distribution), Some(home), Some(cwd)) = (distribution, home, cwd) else {
            return Ok(None);
        };
        if distribution.is_empty() || !home.starts_with('/') || !cwd.starts_with('/') {
            return Ok(None);
        }
        let reads_shim = reads_shim.is_some_and(|line| !line.is_empty());
        Ok(Some(WslSession {
            distribution: distribution.to_string(),
            home: home.to_string(),
            cwd: cwd.to_string(),
            integration: if launch.command {
                Vec::new()
            } else {
                login_shell_integration(shell, reads_shim.then_some(shim.as_str()))
            },
        }))
    }

    /// Start a distribution and keep it running until it is stopped or Muxus ends.
    pub fn start(&self, name: &str) -> Result<(), String> {
        let distribution = self.known(name)?;
        let key = distribution.to_lowercase();
        if self.inner.state().keepers.contains_key(&key) {
            return Ok(());
        }
        self.prepare(&WslLaunch {
            distribution: Some(distribution.clone()),
            options: vec!["-d".to_string(), distribution.clone()],
            command: true,
        })?;
        let mut state = self.inner.state();
        if state.keepers.contains_key(&key) {
            return Ok(());
        }
        let keeper = self.inner.tools.hold(&distribution);
        state.made += 1;
        let made = state.made;
        state.keepers.insert(key.clone(), (made, keeper.clone()));
        // Outside the lock: a keeper that could not be started says so at once.
        drop(state);
        let inner = Arc::downgrade(&self.inner);
        keeper.on_exit(Box::new(move || {
            let Some(inner) = inner.upgrade() else {
                return;
            };
            let mut state = inner.state();
            if state.keepers.get(&key).map(|(made, _)| *made) == Some(made) {
                state.keepers.remove(&key);
            }
        }));
        Ok(())
    }

    /// Stop a distribution, and with it every terminal and program in it.
    pub fn stop(&self, name: &str) -> Result<(), String> {
        let distribution = self.known(name)?;
        let result = self.inner.tools.run(
            &["--terminate".to_string(), distribution.clone()],
            WslCommandOptions {
                timeout: Some(START_TIMEOUT),
                ..WslCommandOptions::default()
            },
        );
        if result.code != Some(0) {
            let detail = one_line(&format!("{} {}", result.stdout, result.stderr));
            return Err(if detail.is_empty() {
                format!("WSL could not stop “{distribution}”.")
            } else {
                format!("WSL could not stop “{distribution}”: {detail}")
            });
        }
        let key = distribution.to_lowercase();
        let keeper = {
            let mut state = self.inner.state();
            state.running_now = None;
            // The watcher ended with the distribution.
            state.watchers.remove(&key);
            state.watched_elsewhere.remove(&key);
            state.sessions.remove(&key);
            state.keepers.remove(&key)
        };
        if let Some((_, keeper)) = keeper {
            keeper.release();
        }
        Ok(())
    }

    /// Muxus is closing. The watchers stay: the sessions they keep a distribution running for
    /// outlive Muxus.
    pub fn close(&self) {
        let keepers: Vec<_> = self.inner.state().keepers.drain().collect();
        for (_, (_, keeper)) in keepers {
            keeper.release();
        }
    }

    /// Only a name WSL itself registered is passed on to it.
    fn known(&self, name: &str) -> Result<String, String> {
        let wanted = name.to_lowercase();
        (self.inner.installed)()
            .into_iter()
            .find(|distribution| distribution.name.to_lowercase() == wanted)
            .map(|found| found.name)
            .ok_or_else(|| wsl_failure_message("Wsl/Service/WSL_E_DISTRO_NOT_FOUND", Some(name)))
    }
}
