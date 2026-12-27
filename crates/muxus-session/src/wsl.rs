//! The WSL distributions of this computer as hosts of their own: started and stopped
//! (`server/src/routes/local-shells.ts`), asked through `wsl.exe` for what they run
//! (`inWsl` of `server/src/routes/environments.ts`) and reached into
//! (`server/src/local/wsl-hosts.ts`). Nothing is installed in one.
//!
//! [`WslHosts`] is the backend's one: which distributions run, what of Muxus keeps one
//! running, and what a distribution nothing keeps running last answered. A list that asked
//! such a distribution every few seconds would keep it running for good, since every command
//! run in one puts off the moment WSL stops it.
//!
//! What reads a distribution's sessions (tmux here, Rex beside it) goes through
//! [`WslHosts::within`] and [`WslHosts::polled`], says what it found with
//! [`WslHosts::note_kept`], and reaches the distribution with [`WslHosts::probe_runner`],
//! [`WslHosts::tmux_host`] and [`WslHosts::socket_stream`].

pub mod process;

use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use muxus_core::api::{WslDistribution, WslDistributionsResponse};
use muxus_core::js::utf16_len;
use muxus_core::platform::Platform;
use muxus_core::wsl::WslLaunch;
use muxus_local::wsl::distributions::{
    InstalledDistributions, WslDistributions, WslDistributionsOptions, WslSession, WslTools,
    wsl_session_watch,
};
use muxus_local::wsl::hosts::{
    WslSocketRelay, WslTarget, wsl_exec_args, wsl_host_key, wsl_relay_script,
};
use muxus_local::wsl::system::{SystemWslTools, system_wsl_executable};
use muxus_tmux::TmuxHost;

pub use process::WslStream;

use crate::backend::{Backend, Shared};
use crate::environments::probe::{ProbeRunner, host_tool_path, shell_probe_runner};
use crate::error::{ApiError, ApiResult};
use crate::tmux::{process_tmux_open, tmux_probe_run};

/// How seldom a WSL distribution is read that nothing of Muxus keeps running
/// (`WSL_IDLE_READ_MS`).
const WSL_IDLE_READ: Duration = Duration::from_secs(60);

/// How long a distribution may take to answer before the tab that waits for it says so
/// (`WSL_BOOT_NOTICE_MS`). A running one answers at once; a stopped one boots first.
pub const WSL_BOOT_NOTICE: Duration = Duration::from_millis(300);

/// What the WSL of a backend is made of. Left as it is, it is the computer's own; a test
/// gives it one that answers as the test says.
#[derive(Clone, Default)]
pub struct WslOptions {
    /// What WSL itself is asked with; `None` is the `wsl.exe` of this computer.
    pub tools: Option<Arc<dyn WslTools>>,
    /// The installed distributions; `None` reads them from the registry.
    pub installed: Option<Arc<InstalledDistributions>>,
    /// The program that runs a command in a distribution; `None` is `wsl.exe` by its full
    /// path.
    pub program: Option<String>,
}

/// Which of the things that keep sessions in a distribution a reading is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WslKept {
    Rex,
    Tmux,
}

/// A distribution that runs, with what reaches into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WslReached {
    /// Its name as WSL registered it.
    pub distribution: String,
    pub target: WslTarget,
    /// Names its connections, as an SSH connection's id names that ([`wsl_host_key`]).
    pub key: String,
}

type Forget = Box<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct State {
    /// What a distribution nothing keeps running last answered, by the kind of reading and
    /// its host.
    idle_readings: HashMap<String, (Instant, Arc<dyn Any + Send + Sync>)>,
    /// How many sessions the last reading of each kind found in a distribution, by its key;
    /// `None` for one that could not be read.
    kept: HashMap<String, HashMap<WslKept, Option<usize>>>,
}

/// The WSL of this computer, for the routes and the terminals of a backend.
pub struct WslHosts {
    /// Which distributions there are, which run, and what keeps one running.
    pub distributions: WslDistributions,
    program: String,
    tool_path: String,
    /// Where the files of the shell integration are, once a terminal said so.
    shim: Arc<Mutex<Option<PathBuf>>>,
    state: Mutex<State>,
    /// Who else stays connected to a distribution between requests.
    connected: Mutex<Vec<Forget>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl WslHosts {
    pub fn new(options: WslOptions) -> Self {
        let tool_path = host_tool_path();
        let shim = Arc::new(Mutex::new(None::<PathBuf>));
        let shim_folder = shim.clone();
        Self {
            distributions: WslDistributions::new(WslDistributionsOptions {
                tools: options.tools.unwrap_or_else(|| Arc::new(SystemWslTools)),
                installed: options
                    .installed
                    .unwrap_or_else(|| Arc::new(muxus_local::wsl::list_wsl_distributions)),
                shim_folder: Arc::new(move || lock(&shim_folder).clone()),
                watch_script: wsl_session_watch(&tool_path),
                clock: None,
            }),
            program: options.program.unwrap_or_else(system_wsl_executable),
            tool_path,
            shim,
            state: Mutex::default(),
            connected: Mutex::default(),
        }
    }

    /// `listener` is told the key of a distribution no connection should stay open to: one
    /// that stopped, or one nothing of Muxus keeps running, where a connection left open
    /// would keep it running by itself.
    pub fn on_let_go(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        lock(&self.connected).push(Box::new(listener));
    }

    fn let_go(&self, key: &str) {
        for forget in lock(&self.connected).iter() {
            forget(key);
        }
    }

    /// Ask WSL off the runtime's threads: `wsl.exe` is waited for. `None` when the backend
    /// went meanwhile.
    async fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&WslDistributions) -> T + Send + 'static,
    ) -> Option<T> {
        let distributions = self.distributions.clone();
        tokio::task::spawn_blocking(move || work(&distributions))
            .await
            .ok()
    }

    /// The `wsl.exe` everything in a distribution is run through.
    pub fn program(&self) -> &str {
        &self.program
    }

    /// The installed distributions, and which of them run.
    pub async fn list(&self) -> Vec<WslDistribution> {
        self.ask(WslDistributions::list).await.unwrap_or_default()
    }

    /// The name WSL registered a distribution under, or that of the default one.
    pub async fn resolve(&self, name: Option<&str>) -> Result<String, String> {
        let name = name.map(str::to_string);
        self.ask(move |wsl| wsl.resolve(name.as_deref()))
            .await
            .unwrap_or_else(|| Err("WSL was not asked.".to_string()))
    }

    /// Whether it runs, without starting it; assumed when WSL does not say.
    pub async fn is_running(&self, distribution: &str) -> bool {
        let name = distribution.to_string();
        self.ask(move |wsl| wsl.is_running(&name))
            .await
            .unwrap_or(true)
    }

    /// Start what a launch enters and ask where it lands. `integration_root` is where the
    /// environment local terminals start from keeps the files of the shell integration.
    pub async fn prepare(
        &self,
        launch: WslLaunch,
        integration_root: Option<&Path>,
    ) -> Result<Option<WslSession>, String> {
        if let Some(root) = integration_root {
            *lock(&self.shim) = Some(root.to_path_buf());
        }
        self.ask(move |wsl| wsl.prepare(&launch))
            .await
            .unwrap_or(Ok(None))
    }

    /// A session was just started in a distribution, by Muxus: there is at least one now, and
    /// the distribution is kept running for it.
    pub async fn session_started(&self, distribution: &str) {
        let name = distribution.to_string();
        self.ask(move |wsl| wsl.session_started(&name)).await;
    }

    /// Tell the distribution's keeper what a reading found: how many sessions of one kind it
    /// keeps, or `None` for a server that could not be read, which says nothing. The count
    /// that keeps the distribution running is that of all kinds together, as each was last
    /// read.
    pub async fn note_kept(&self, reached: &WslReached, kind: WslKept, sessions: Option<usize>) {
        let count = {
            let mut state = lock(&self.state);
            let kept = state.kept.entry(reached.key.clone()).or_default();
            kept.insert(kind, sessions);
            let count: usize = kept.values().flatten().sum();
            (count > 0 || kept.values().all(Option::is_some)).then_some(count)
        };
        let Some(count) = count else {
            return;
        };
        let name = reached.distribution.clone();
        let count = u32::try_from(count).unwrap_or(u32::MAX);
        self.ask(move |wsl| wsl.note_sessions(&name, count)).await;
    }

    /// Probes in a distribution, fed to its `sh` as one script (`wslProbeRunner`).
    pub fn probe_runner(&self, target: &WslTarget) -> ProbeRunner {
        shell_probe_runner(
            self.program.clone(),
            wsl_exec_args(target, &["/bin/sh", "-s"]),
            None,
        )
    }

    /// How Muxus reaches a distribution's tmux (`wslTmuxHost`).
    pub fn tmux_host(&self, target: &WslTarget) -> TmuxHost {
        TmuxHost {
            key: wsl_host_key(target),
            run: tmux_probe_run(self.probe_runner(target)),
            open: Some(process_tmux_open(
                self.program.clone(),
                wsl_exec_args(target, &["/bin/sh"]),
                None,
            )),
        }
    }

    /// A program in a distribution as one stream (`wslStream`).
    pub fn stream<S: AsRef<str>>(
        &self,
        target: &WslTarget,
        argv: &[S],
    ) -> std::io::Result<WslStream> {
        WslStream::open(&self.program, &wsl_exec_args(target, argv))
    }

    /// A stream to a Unix socket in a distribution, carried by the first tool the
    /// distribution has for that (`wslRexDial`). Fails with the reason when `wsl.exe` cannot
    /// be started; a distribution without such a tool ends the stream with its words.
    pub fn socket_stream(&self, target: &WslTarget, socket: &str) -> Result<WslStream, String> {
        let script = wsl_relay_script(&self.tool_path, &WslSocketRelay::ALL);
        self.stream(target, &["/bin/sh", "-c", &script, "muxus", socket])
            .map_err(|error| error.to_string())
    }

    fn forget_readings(&self, key: &str) {
        let host = format!("\n{key}");
        lock(&self.state)
            .idle_readings
            .retain(|reading, _| !reading.ends_with(&host));
    }

    /// What has to hold before anything runs in the distribution `name` (the head of
    /// `inWsl`). One that is stopped is left stopped unless `start` says a person asked for
    /// something there.
    async fn enter(&self, shared: &Shared, name: &str, start: bool) -> ApiResult<WslReached> {
        if shared.platform() != Platform::Windows {
            return Err(ApiError::not_found("WSL is part of Windows."));
        }
        let distribution = self
            .resolve(Some(name))
            .await
            .map_err(|message| ApiError::new(404, message))?;
        let target = WslTarget::new(distribution.clone());
        let key = wsl_host_key(&target);
        if !self.is_running(&distribution).await {
            self.forget_readings(&key);
            lock(&self.state).kept.remove(&key);
            self.let_go(&key);
            shared
                .tmux
                .forget(&key, Some(&format!("“{distribution}” was stopped.")));
            if !start {
                return Err(ApiError::new(
                    409,
                    format!("“{distribution}” is not running."),
                ));
            }
            let launch = WslLaunch {
                distribution: Some(distribution.clone()),
                options: vec!["-d".to_string(), distribution.clone()],
                command: true,
            };
            self.prepare(launch, None)
                .await
                .map_err(|message| ApiError::new(502, message))?;
        }
        Ok(WslReached {
            distribution,
            target,
            key,
        })
    }

    /// After something ran in a distribution: the connection its sessions are read over
    /// would keep it running by itself.
    fn leave(&self, reached: &WslReached) {
        if !self.distributions.held(&reached.distribution) {
            self.let_go(&reached.key);
        }
    }

    /// Run `work` in the distribution `name`. One that is stopped is left stopped, and the
    /// request fails, unless `start` says a person asked for something there.
    pub(crate) async fn within<T, F, Fut>(
        &self,
        shared: &Shared,
        name: &str,
        start: bool,
        work: F,
    ) -> ApiResult<T>
    where
        F: FnOnce(WslReached) -> Fut,
        Fut: Future<Output = ApiResult<T>>,
    {
        let reached = self.enter(shared, name, start).await?;
        let result = work(reached.clone()).await;
        // What was read before something was asked for there is out of date.
        if start && result.is_ok() {
            self.forget_readings(&reached.key);
        }
        self.leave(&reached);
        result
    }

    /// A reading of the distribution `name` that lists ask for again and again, named by
    /// `kind`. For a distribution nothing of Muxus keeps running it is taken seldom, and no
    /// connection is left open to it, so that it stops when WSL would stop it. `fresh` takes
    /// it now all the same. A stopped distribution is not started for it.
    pub(crate) async fn polled<T, F, Fut>(
        &self,
        shared: &Shared,
        name: &str,
        kind: &str,
        fresh: bool,
        work: F,
    ) -> ApiResult<T>
    where
        T: Clone + Send + Sync + 'static,
        F: FnOnce(WslReached) -> Fut,
        Fut: Future<Output = ApiResult<T>>,
    {
        let reached = self.enter(shared, name, false).await?;
        let reading = format!("{kind}\n{}", reached.key);
        if !fresh && !self.distributions.held(&reached.distribution) {
            let last = lock(&self.state)
                .idle_readings
                .get(&reading)
                .filter(|(at, _)| at.elapsed() < WSL_IDLE_READ)
                .and_then(|(_, value)| value.downcast_ref::<T>().cloned());
            if let Some(last) = last {
                return Ok(last);
            }
        }
        let result = work(reached.clone()).await;
        if let Ok(value) = &result {
            lock(&self.state)
                .idle_readings
                .insert(reading, (Instant::now(), Arc::new(value.clone())));
        }
        self.leave(&reached);
        result
    }

    /// Muxus is closing: what it kept running at a person's wish is let go. The watchers
    /// stay, since the sessions they keep a distribution running for outlive Muxus.
    pub fn close(&self) {
        self.distributions.close();
    }
}

/// `z.string().min(1).max(256)`.
fn distribution_name(name: &str) -> ApiResult<String> {
    if name.is_empty() || utf16_len(name) > 256 {
        return Err(ApiError::bad_request("a distribution name is required"));
    }
    Ok(name.to_string())
}

impl Backend {
    /// `GET /api/local-shells/wsl`: read on every request, so a distribution installed or
    /// removed while Muxus runs shows up the next time the list is asked for.
    pub async fn wsl_distributions(&self) -> ApiResult<WslDistributionsResponse> {
        self.run(|shared| async move {
            Ok(WslDistributionsResponse {
                distributions: shared.wsl.list().await,
            })
        })
        .await
    }

    /// `POST /api/local-shells/wsl/start`: start a distribution and keep it running until it
    /// is stopped or Muxus ends. Answers with the list as it is then.
    pub async fn wsl_start(&self, name: &str) -> ApiResult<WslDistributionsResponse> {
        let name = distribution_name(name)?;
        self.run(move |shared| async move {
            shared
                .wsl
                .ask(move |wsl| wsl.start(&name))
                .await
                .unwrap_or(Ok(()))
                .map_err(|message| ApiError::new(502, message))?;
            Ok(WslDistributionsResponse {
                distributions: shared.wsl.list().await,
            })
        })
        .await
    }

    /// `POST /api/local-shells/wsl/stop`: stop a distribution, and with it every terminal
    /// and program in it. Answers with the list as it is then.
    pub async fn wsl_stop(&self, name: &str) -> ApiResult<WslDistributionsResponse> {
        let name = distribution_name(name)?;
        self.run(move |shared| async move {
            let stopped = name.clone();
            shared
                .wsl
                .ask(move |wsl| wsl.stop(&name))
                .await
                .unwrap_or(Ok(()))
                .map_err(|message| ApiError::new(502, message))?;
            // Nothing of it is known any more.
            if let Ok(distribution) = shared.wsl.resolve(Some(&stopped)).await {
                let key = wsl_host_key(&WslTarget::new(distribution));
                shared.wsl.forget_readings(&key);
                lock(&shared.wsl.state).kept.remove(&key);
            }
            Ok(WslDistributionsResponse {
                distributions: shared.wsl.list().await,
            })
        })
        .await
    }
}
