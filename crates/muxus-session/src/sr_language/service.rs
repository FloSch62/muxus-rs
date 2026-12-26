//! The srpls language servers (`server/src/sr-language/service.ts`): one program per language,
//! started when the first file of it opens in any window and stopped a while after the last
//! one closes. Nothing is downloaded until a window asks for it.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use muxus_core::js::utf16_prefix;
use muxus_core::sr_language::{
    SrConfigFormat, SrDiagnostic, SrDocumentState, SrDownloadProgress, SrDownloadWhat,
    SrInstalledModels, SrLanguageCall, SrLanguageClientMessage, SrLanguageId,
    SrLanguageServerMessage, SrLanguageStatus, SrPerLanguage, SrRunningServer, SrServerState,
    SrServerStatus, SrVersions,
};
use regex::Regex;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use super::http::{HyperSrHttp, SrHttp};
use super::install::{
    install_srpls, installed_srpls_versions, remove_other_srpls_versions, srpls_binary_path,
    srpls_installed,
};
use super::lsp_process::{LspCommand, LspProcess, REQUEST_TIMEOUT};
use super::models::{
    ModelCatalog, ModelCatalogOptions, OnProgress, directory_bytes, installed_versions,
    model_directory, model_root, nearest_version, remove_models, srpls_home,
};
use super::process_memory::process_memory;
use super::release::{SRPLS_VERSION, SrplsAsset, srpls_asset};
use super::{Promise, SrError, promise, resolved};

/// A language server with nothing open is stopped after this long: SR OS models hold about
/// half a gigabyte.
const DEFAULT_IDLE: Duration = Duration::from_secs(3 * 60);
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 3;
/// A language server that stopped by itself is started again after this long.
const RESTART_DELAY: Duration = Duration::from_secs(1);
/// After the download of a newer srpls failed, the release before it checks this long before
/// it is tried again.
const UPDATE_RETRY: Duration = Duration::from_secs(15 * 60);
const INITIALIZE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a language server gets to stop when the backend closes.
const CLOSE_GRACE: Duration = Duration::from_millis(300);
const STOP_GRACE: Duration = Duration::from_secs(1);
/// The variable that names a srpls to run instead of the downloaded one.
pub const SRPLS_PATH_VAR: &str = "MUXUS_SRPLS_PATH";
/// How the downloads name Muxus to GitHub.
const USER_AGENT: &str = "Muxus";

/// Chooses the program a language runs with (tests, a build of one's own).
pub type CommandFor = Arc<dyn Fn(SrLanguageId) -> Option<LspCommand> + Send + Sync>;

#[derive(Clone)]
pub struct SrLanguageServiceOptions {
    /// Where the srpls program and the list of releases are kept.
    pub data_directory: PathBuf,
    /// Home folder whose .srpls holds the models; the user's by default.
    pub home: Option<PathBuf>,
    /// Run this instead of the downloaded program (tests, a build of one's own).
    pub command: Option<CommandFor>,
    /// The srpls release to download instead of the pinned build for this computer (tests).
    pub asset: Option<SrplsAsset>,
    /// The network (`fetch`); the real one by default.
    pub http: Option<Arc<dyn SrHttp>>,
    /// How long a language server with nothing open keeps running; three minutes by default.
    pub idle: Option<Duration>,
    /// Reads [`SRPLS_PATH_VAR`]; this process's environment by default.
    pub env: Option<crate::EnvLookup>,
}

impl SrLanguageServiceOptions {
    /// The defaults for a data directory.
    pub fn new(data_directory: impl Into<PathBuf>) -> Self {
        Self {
            data_directory: data_directory.into(),
            home: None,
            command: None,
            asset: None,
            http: None,
            idle: None,
            env: None,
        }
    }
}

impl std::fmt::Debug for SrLanguageServiceOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrLanguageServiceOptions")
            .field("data_directory", &self.data_directory)
            .field("home", &self.home)
            .field("asset", &self.asset)
            .field("idle", &self.idle)
            .finish_non_exhaustive()
    }
}

/// The real network, built when something is first downloaded.
struct LazyHttp(OnceLock<HyperSrHttp>);

#[async_trait::async_trait]
impl SrHttp for LazyHttp {
    async fn get(
        &self,
        url: &str,
        accept: Option<&str>,
    ) -> Result<super::http::SrHttpResponse, String> {
        self.0
            .get_or_init(|| HyperSrHttp::new(USER_AGENT))
            .get(url, accept)
            .await
    }
}

struct OpenDocument {
    session: u64,
    doc: String,
    uri: String,
    language: SrLanguageId,
    text: String,
    version: u64,
    /// Sent to the running server.
    opened: bool,
    state: SrDocumentState,
}

struct Running {
    /// Tells this program from the ones before and after it.
    id: u64,
    lsp: LspProcess,
}

struct Runtime {
    state: SrServerState,
    process: Option<Running>,
    /// The start in progress, or the one that made `process`, with a number of its own.
    ready: Option<(u64, Promise<Option<LspProcess>>)>,
    idle_timer: Option<JoinHandle<()>>,
    restarts: Vec<Instant>,
    /// Stopped on purpose: its exit is not a crash.
    stopping: bool,
}

impl Runtime {
    fn new() -> Self {
        Self {
            state: SrServerState {
                status: SrServerStatus::Stopped,
                message: None,
                download: None,
                server_version: SRPLS_VERSION.to_string(),
                updating_from: None,
                token_types: None,
            },
            process: None,
            ready: None,
            idle_timer: None,
            restarts: Vec::new(),
            stopping: false,
        }
    }

    fn clear_idle_timer(&mut self) {
        if let Some(timer) = self.idle_timer.take() {
            timer.abort();
        }
    }

    fn may_restart(&mut self) -> bool {
        self.restarts.retain(|at| at.elapsed() < RESTART_WINDOW);
        self.restarts.len() < MAX_RESTARTS
    }
}

#[derive(Debug, Clone)]
struct ReadyProgram {
    command: LspCommand,
    version: String,
    /// Why it is not the release Muxus pins.
    message: Option<String>,
}

/// How srpls runs for a language, or why it does not.
enum Program {
    Ready(ReadyProgram),
    /// Set up before in a release Muxus no longer pins: the pinned one replaces it.
    Outdated(ReadyProgram),
    Missing,
    Unsupported,
}

struct SessionEntry {
    /// Called with the service's state locked: it must hand the message on without calling
    /// back into the service.
    sink: Box<dyn Fn(SrLanguageServerMessage) + Send + Sync>,
    /// The window's name of a document → the name srpls knows it by.
    documents: HashMap<String, String>,
    next_document: u64,
}

struct State {
    runtimes: SrPerLanguage<Runtime>,
    /// In the order they were opened, as srpls is told of them.
    documents: Vec<OpenDocument>,
    sessions: BTreeMap<u64, SessionEntry>,
    next_session: u64,
    next_number: u64,
    closed: bool,
    /// The download of the pinned srpls, shared by both languages: they run the same program.
    installing: Option<Promise<Result<(), SrError>>>,
    /// When the download of a newer srpls last failed, and why.
    update_failure: Option<(Instant, String)>,
    removing_old_releases: Option<Promise<()>>,
    old_releases_checked: bool,
}

impl State {
    fn number(&mut self) -> u64 {
        self.next_number += 1;
        self.next_number
    }

    fn document(&mut self, uri: &str) -> Option<&mut OpenDocument> {
        self.documents
            .iter_mut()
            .find(|document| document.uri == uri)
    }

    fn has_documents(&self, language: SrLanguageId) -> bool {
        self.documents
            .iter()
            .any(|document| document.language == language)
    }

    fn uris_of(&self, language: SrLanguageId) -> Vec<String> {
        self.documents
            .iter()
            .filter(|document| document.language == language)
            .map(|document| document.uri.clone())
            .collect()
    }

    fn send(&self, session: u64, message: SrLanguageServerMessage) {
        if let Some(entry) = self.sessions.get(&session) {
            (entry.sink)(message);
        }
    }
}

/// An error message as a sentence of its own.
fn sentence(text: &str) -> String {
    let trimmed = muxus_core::js::js_trim(text);
    let mut characters = trimmed.chars();
    let capital: String = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    if capital.ends_with(['.', '!', '?']) {
        capital
    } else {
        format!("{capital}.")
    }
}

/// Positions and severities as the editors need them; the rest of an LSP diagnostic is dropped.
fn diagnostics_of(raw: Option<&Value>) -> Vec<SrDiagnostic> {
    let Some(entries) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            Some(SrDiagnostic {
                range: serde_json::from_value(entry.get("range")?.clone()).ok()?,
                message: entry.get("message")?.as_str()?.to_string(),
                severity: entry
                    .get("severity")
                    .and_then(Value::as_u64)
                    .filter(|severity| *severity != 0)
                    .and_then(|severity| u32::try_from(severity).ok()),
            })
        })
        .collect()
}

static GO_FAILURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:panic|fatal error):").expect("a valid pattern"));
static INFO_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bINFO\b").expect("a valid pattern"));

/// The line of stderr that says why srpls stopped. A Go panic prints its reason first and a
/// stack after it.
fn reason_in(stderr: &str) -> Option<&str> {
    let lines: Vec<&str> = muxus_core::js::js_trim(stderr)
        .split('\n')
        .map(muxus_core::js::js_trim)
        .collect();
    lines
        .iter()
        .find(|line| GO_FAILURE.is_match(line))
        .or_else(|| {
            lines.iter().rfind(|line| {
                !line.is_empty()
                    && !INFO_LINE.is_match(line)
                    && !line.starts_with('/')
                    && !line.starts_with("goroutine")
            })
        })
        .copied()
}

/// This process's environment with another home folder: srpls finds its models under the home
/// folder itself.
fn environment_with_home(home: &Path) -> Vec<(OsString, OsString)> {
    let replaced = |name: &OsString| {
        let name = name.to_string_lossy();
        if cfg!(windows) {
            name.eq_ignore_ascii_case("HOME") || name.eq_ignore_ascii_case("USERPROFILE")
        } else {
            name == "HOME" || name == "USERPROFILE"
        }
    };
    let mut env: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(name, _)| !replaced(name))
        .collect();
    env.push(("HOME".into(), home.into()));
    env.push(("USERPROFILE".into(), home.into()));
    env
}

struct Inner {
    options: SrLanguageServiceOptions,
    runtime: tokio::runtime::Handle,
    http: Arc<dyn SrHttp>,
    catalog: Arc<ModelCatalog>,
    state: Mutex<State>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // A service let go of without `close` leaves no program behind.
        let state = self
            .state
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for language in SrLanguageId::ALL {
            let runtime = state.runtimes.get_mut(language);
            runtime.clear_idle_timer();
            if let Some(running) = &runtime.process {
                running.lsp.kill();
            }
        }
    }
}

/// The srpls language servers. Clones are the same service.
#[derive(Clone)]
pub struct SrLanguageService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SrLanguageService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrLanguageService")
            .field("options", &self.inner.options)
            .finish_non_exhaustive()
    }
}

impl SrLanguageService {
    /// The service, with its language servers and downloads on `runtime`. Nothing starts and
    /// nothing is read until a window opens a file.
    pub fn new(options: SrLanguageServiceOptions, runtime: tokio::runtime::Handle) -> Self {
        let http: Arc<dyn SrHttp> = match &options.http {
            Some(http) => http.clone(),
            None => Arc::new(LazyHttp(OnceLock::new())),
        };
        let catalog = ModelCatalog::new(ModelCatalogOptions {
            cache_directory: options.data_directory.clone(),
            home: options.home.clone(),
            http: http.clone(),
            now: None,
            runtime: runtime.clone(),
        });
        Self {
            inner: Arc::new(Inner {
                options,
                runtime,
                http,
                catalog,
                state: Mutex::new(State {
                    runtimes: SrPerLanguage {
                        sros: Runtime::new(),
                        srlinux: Runtime::new(),
                    },
                    documents: Vec::new(),
                    sessions: BTreeMap::new(),
                    next_session: 1,
                    next_number: 0,
                    closed: false,
                    installing: None,
                    update_failure: None,
                    removing_old_releases: None,
                    old_releases_checked: false,
                }),
            }),
        }
    }

    /// Nokia's releases with models, and their download.
    pub fn catalog(&self) -> &Arc<ModelCatalog> {
        &self.inner.catalog
    }

    /// A window's socket: `send` receives what the window is told, starting with the state of
    /// both languages. It is called while the service is busy and must only hand the message
    /// on (into a channel), never call the service.
    pub fn open_session(
        &self,
        send: impl Fn(SrLanguageServerMessage) + Send + Sync + 'static,
    ) -> SrLanguageSession {
        let mut state = self.inner.lock();
        let id = state.next_session;
        state.next_session += 1;
        for language in SrLanguageId::ALL {
            send(SrLanguageServerMessage::Server {
                language,
                state: state.runtimes.get(language).state.clone(),
            });
        }
        state.sessions.insert(
            id,
            SessionEntry {
                sink: Box::new(send),
                documents: HashMap::new(),
                next_document: 1,
            },
        );
        SrLanguageSession {
            service: self.inner.clone(),
            id,
            closed: AtomicBool::new(false),
        }
    }

    /// Download what a language needs: the program when it is missing, and the models of
    /// `version`. Documents waiting for either are checked again.
    pub async fn setup(
        &self,
        language: SrLanguageId,
        version: Option<&str>,
    ) -> Result<(), SrError> {
        self.inner
            .setup(language, version.map(str::to_string))
            .await
    }

    /// Stop the server if it runs, and start it again for the files open.
    pub async fn restart(&self, language: SrLanguageId) {
        self.inner.restart(language).await;
    }

    /// The program and the models on this computer, for the settings.
    pub async fn status(&self) -> SrLanguageStatus {
        self.inner.status().await
    }

    /// Remove the models of a release; false when there were none.
    pub async fn remove_models(
        &self,
        language: SrLanguageId,
        version: &str,
    ) -> Result<bool, SrError> {
        remove_models(language, version, self.inner.home()).await
    }

    pub fn model_root(&self, language: SrLanguageId) -> PathBuf {
        model_root(language, self.inner.home())
    }

    /// Stop both language servers; nothing starts afterwards.
    pub async fn close(&self) {
        let stopping: Vec<LspProcess> = {
            let mut state = self.inner.lock();
            state.closed = true;
            SrLanguageId::ALL
                .into_iter()
                .filter_map(|language| {
                    let runtime = state.runtimes.get_mut(language);
                    runtime.clear_idle_timer();
                    runtime.stopping = true;
                    runtime.process.as_ref().map(|running| running.lsp.clone())
                })
                .collect()
        };
        let stops = stopping.iter().map(|lsp| lsp.stop(CLOSE_GRACE));
        futures_util::future::join_all(stops).await;
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn home(&self) -> Option<&Path> {
        self.options.home.as_deref()
    }

    fn asset(&self) -> Option<SrplsAsset> {
        self.options.asset.clone().or_else(srpls_asset)
    }

    fn binary(&self) -> PathBuf {
        srpls_binary_path(
            &self.options.data_directory,
            self.asset().as_ref(),
            SRPLS_VERSION,
        )
    }

    /// The srpls a variable of the environment names.
    fn override_path(&self) -> Option<String> {
        match &self.options.env {
            Some(lookup) => lookup(SRPLS_PATH_VAR),
            None => std::env::var(SRPLS_PATH_VAR).ok(),
        }
        .filter(|path| !path.is_empty())
    }

    /// How to run srpls for a language, or why it cannot run.
    async fn program(&self, language: SrLanguageId) -> Program {
        if let Some(custom) = self
            .options
            .command
            .as_ref()
            .and_then(|command| command(language))
        {
            return Program::Ready(ReadyProgram {
                command: custom,
                version: SRPLS_VERSION.to_string(),
                message: None,
            });
        }
        let env = self.home().map(environment_with_home);
        let run = |command: PathBuf, version: &str| ReadyProgram {
            command: LspCommand {
                command,
                args: vec!["--nos".to_string(), language.as_str().to_string()],
                env: env.clone(),
            },
            version: version.to_string(),
            message: None,
        };
        if let Some(path) = self.override_path() {
            return Program::Ready(run(path.into(), SRPLS_VERSION));
        }
        let Some(asset) = self.asset() else {
            return Program::Unsupported;
        };
        let binary = self.binary();
        if srpls_installed(&binary).await {
            return Program::Ready(run(binary, SRPLS_VERSION));
        }
        let directory = &self.options.data_directory;
        match installed_srpls_versions(directory, Some(&asset))
            .await
            .first()
        {
            Some(previous) => Program::Outdated(run(
                srpls_binary_path(directory, Some(&asset), previous),
                previous,
            )),
            None => Program::Missing,
        }
    }

    /// Change what the windows are told of a language. With `replace`, only its status, release
    /// and token types are kept from before.
    fn set_state(
        &self,
        state: &mut State,
        language: SrLanguageId,
        replace: bool,
        patch: impl FnOnce(&mut SrServerState),
    ) {
        let runtime = state.runtimes.get_mut(language);
        if replace {
            runtime.state.message = None;
            runtime.state.download = None;
            runtime.state.updating_from = None;
        }
        patch(&mut runtime.state);
        let told = runtime.state.clone();
        for entry in state.sessions.values() {
            (entry.sink)(SrLanguageServerMessage::Server {
                language,
                state: told.clone(),
            });
        }
    }

    /// Download the pinned srpls once for both languages: they run the same program.
    fn install(
        self: &Arc<Self>,
        language: SrLanguageId,
        updating_from: Option<&str>,
    ) -> Promise<Result<(), SrError>> {
        let mut state = self.lock();
        self.set_state(&mut state, language, false, |told| {
            told.status = SrServerStatus::Installing;
            told.message = None;
            if let Some(from) = updating_from {
                told.updating_from = Some(from.to_string());
            }
        });
        if let Some(installing) = &state.installing {
            return installing.clone();
        }
        let this = self.clone();
        let installing = promise(&self.runtime, async move {
            let progress = {
                let this = this.clone();
                move |download: SrDownloadProgress| {
                    let mut state = this.lock();
                    for other in SrLanguageId::ALL {
                        this.set_state(&mut state, other, false, |told| {
                            told.download = Some(download.clone());
                        });
                    }
                }
            };
            let result = install_srpls(
                &this.binary(),
                this.asset().as_ref(),
                this.http.as_ref(),
                &progress,
            )
            .await;
            if result.is_ok() {
                drop(this.remove_old_releases());
            }
            let mut state = this.lock();
            state.installing = None;
            for other in SrLanguageId::ALL {
                let downloading = state.runtimes.get(other).state.download.as_ref();
                if downloading.is_some_and(|download| download.what == SrDownloadWhat::Server) {
                    this.set_state(&mut state, other, false, |told| told.download = None);
                }
            }
            result
        });
        state.installing = Some(installing.clone());
        installing
    }

    /// srpls was set up before, in a release this Muxus no longer pins. The user agreed to
    /// srpls then, so the pinned release is downloaded in its place without asking again.
    /// While that fails, the release before it keeps checking, and the download is tried again
    /// a while later or on Restart.
    async fn update(self: &Arc<Self>, language: SrLanguageId, previous: ReadyProgram) -> Program {
        let fallback = |reason: &str| {
            Program::Ready(ReadyProgram {
                message: Some(format!(
                    "srpls {SRPLS_VERSION} could not be downloaded, so {} checks until it can. {}",
                    previous.version,
                    sentence(reason)
                )),
                ..previous.clone()
            })
        };
        let failure = self.lock().update_failure.clone();
        if let Some((at, message)) = failure
            && at.elapsed() < UPDATE_RETRY
        {
            return fallback(&message);
        }
        if let Err(error) = self.install(language, Some(&previous.version)).await {
            self.lock().update_failure = Some((Instant::now(), error.0.clone()));
            tracing::warn!(
                language = language.as_str(),
                from = %previous.version,
                to = SRPLS_VERSION,
                error = %error,
                "srpls could not be updated"
            );
            return fallback(&error.0);
        }
        self.lock().update_failure = None;
        match self.program(language).await {
            Program::Outdated(previous) => Program::Ready(previous),
            program => program,
        }
    }

    /// Remove the srpls releases an update left behind. A language still running one moves to
    /// the pinned release first: Windows cannot remove a program while it runs.
    fn remove_old_releases(self: &Arc<Self>) -> Promise<()> {
        let mut state = self.lock();
        self.remove_old_releases_in(&mut state)
    }

    fn remove_old_releases_in(self: &Arc<Self>, state: &mut State) -> Promise<()> {
        if let Some(removing) = &state.removing_old_releases {
            return removing.clone();
        }
        let this = self.clone();
        let removing = promise(&self.runtime, async move {
            for language in SrLanguageId::ALL {
                let outdated = {
                    let state = this.lock();
                    let runtime = state.runtimes.get(language);
                    runtime
                        .process
                        .as_ref()
                        .is_some_and(|running| running.lsp.alive())
                        && runtime.state.server_version != SRPLS_VERSION
                };
                if outdated {
                    this.restart(language).await;
                }
            }
            let removed =
                remove_other_srpls_versions(&this.options.data_directory, SRPLS_VERSION).await;
            if !removed.is_empty() {
                tracing::info!(?removed, "Removed the srpls releases an update replaced");
            }
            this.lock().removing_old_releases = None;
        });
        state.removing_old_releases = Some(removing.clone());
        removing
    }

    fn drop_session(self: &Arc<Self>, session: u64) {
        let mut state = self.lock();
        let Some(entry) = state.sessions.remove(&session) else {
            return;
        };
        drop(entry);
        let uris: Vec<String> = state
            .documents
            .iter()
            .filter(|document| document.session == session)
            .map(|document| document.uri.clone())
            .collect();
        for uri in uris {
            self.close_document(&mut state, &uri);
        }
    }

    fn open(self: &Arc<Self>, session: u64, doc: String, language: SrLanguageId, text: String) {
        let mut state = self.lock();
        let Some(existing) = state
            .sessions
            .get(&session)
            .map(|entry| entry.documents.get(&doc).cloned())
        else {
            return;
        };
        if let Some(existing) = existing {
            self.close_document(&mut state, &existing);
        }
        let Some(entry) = state.sessions.get_mut(&session) else {
            return;
        };
        let uri = format!("muxus-sr://{session}/{}", entry.next_document);
        entry.next_document += 1;
        entry.documents.insert(doc.clone(), uri.clone());
        state.documents.push(OpenDocument {
            session,
            doc,
            uri: uri.clone(),
            language,
            text,
            version: 1,
            opened: false,
            state: SrDocumentState::default(),
        });
        state.runtimes.get_mut(language).clear_idle_timer();
        let ready = self.ensure_running_in(&mut state, language);
        drop(state);
        let this = self.clone();
        self.runtime.spawn(async move {
            if let Some(lsp) = ready.await {
                let mut state = this.lock();
                if let Some(document) = state.document(&uri) {
                    send_open(&lsp, document);
                }
            }
        });
    }

    fn change(&self, session: u64, doc: &str, text: String) {
        let mut state = self.lock();
        let Some(uri) = state
            .sessions
            .get(&session)
            .and_then(|entry| entry.documents.get(doc).cloned())
        else {
            return;
        };
        let state = &mut *state;
        let Some(document) = state
            .documents
            .iter_mut()
            .find(|document| document.uri == uri)
        else {
            return;
        };
        document.text = text;
        document.version += 1;
        let running = state.runtimes.get(document.language).process.as_ref();
        let Some(lsp) = running
            .map(|running| &running.lsp)
            .filter(|lsp| lsp.alive())
        else {
            return;
        };
        if !document.opened {
            return;
        }
        lsp.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": document.uri, "version": document.version },
                "contentChanges": [{ "text": document.text }],
            }),
        );
    }

    fn close(self: &Arc<Self>, session: u64, doc: &str) {
        let mut state = self.lock();
        let uri = state
            .sessions
            .get(&session)
            .and_then(|entry| entry.documents.get(doc).cloned());
        if let Some(uri) = uri {
            self.close_document(&mut state, &uri);
        }
    }

    fn close_document(self: &Arc<Self>, state: &mut State, uri: &str) {
        let Some(index) = state
            .documents
            .iter()
            .position(|document| document.uri == uri)
        else {
            return;
        };
        let document = state.documents.remove(index);
        if let Some(entry) = state.sessions.get_mut(&document.session)
            && entry
                .documents
                .get(&document.doc)
                .is_some_and(|known| known == uri)
        {
            entry.documents.remove(&document.doc);
        }
        let language = document.language;
        let more = state.has_documents(language);
        let closed = state.closed;
        let runtime = state.runtimes.get_mut(language);
        if document.opened
            && let Some(running) = runtime
                .process
                .as_ref()
                .filter(|running| running.lsp.alive())
        {
            running.lsp.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": document.uri } }),
            );
        }
        if !more {
            runtime.clear_idle_timer();
            if closed {
                return;
            }
            let this = Arc::downgrade(self);
            let idle = self.options.idle.unwrap_or(DEFAULT_IDLE);
            runtime.idle_timer = Some(self.runtime.spawn(async move {
                tokio::time::sleep(idle).await;
                if let Some(this) = this.upgrade() {
                    this.stop_idle(language).await;
                }
            }));
        }
    }

    /// The idle time of a language is over: stop its server unless a file of it is open again.
    async fn stop_idle(&self, language: SrLanguageId) {
        let lsp = {
            let mut state = self.lock();
            // The timer has fired: from here on it cannot be cleared, only its work undone.
            state.runtimes.get_mut(language).idle_timer = None;
            if state.has_documents(language) {
                return;
            }
            let runtime = state.runtimes.get_mut(language);
            let Some(running) = &runtime.process else {
                return;
            };
            let lsp = running.lsp.clone();
            runtime.stopping = true;
            lsp
        };
        lsp.stop(STOP_GRACE).await;
    }

    /// The running server of a language, started if a file of it is open.
    fn ensure_running(self: &Arc<Self>, language: SrLanguageId) -> Promise<Option<LspProcess>> {
        let mut state = self.lock();
        self.ensure_running_in(&mut state, language)
    }

    fn ensure_running_in(
        self: &Arc<Self>,
        state: &mut State,
        language: SrLanguageId,
    ) -> Promise<Option<LspProcess>> {
        let number = state.number();
        let runtime = state.runtimes.get_mut(language);
        if let Some((_, ready)) = &runtime.ready {
            return ready.clone();
        }
        if runtime.state.status == SrServerStatus::Failed && !runtime.may_restart() {
            return resolved(None);
        }
        let this = self.clone();
        let ready = promise(&self.runtime, async move {
            let lsp = this.start(language).await;
            let mut state = this.lock();
            let runtime = state.runtimes.get_mut(language);
            let alive = runtime
                .process
                .as_ref()
                .is_some_and(|running| running.lsp.alive());
            // Only this start's own promise is taken back: a newer start may be under way.
            if !alive && runtime.ready.as_ref().is_some_and(|(of, _)| *of == number) {
                runtime.ready = None;
            }
            lsp
        });
        runtime.ready = Some((number, ready.clone()));
        ready
    }

    async fn start(self: &Arc<Self>, language: SrLanguageId) -> Option<LspProcess> {
        if self.lock().closed {
            return None;
        }
        let mut program = self.program(language).await;
        if let Program::Outdated(previous) = program {
            program = self.update(language, previous).await;
        }
        let program = match program {
            Program::Ready(program) | Program::Outdated(program) => program,
            Program::Missing => return self.cannot_start(language, SrServerStatus::Missing),
            Program::Unsupported => {
                return self.cannot_start(language, SrServerStatus::Unsupported);
            }
        };
        let lsp = {
            // One stretch, as in the TypeScript: a close cannot come between the check and the
            // program being known, and the program's exit cannot be reported before it is.
            let mut state = self.lock();
            if state.closed {
                return None;
            }
            // Releases an earlier update could not remove go once the pinned one runs.
            if program.command.command == self.binary() && !state.old_releases_checked {
                state.old_releases_checked = true;
                drop(self.remove_old_releases_in(&mut state));
            }
            self.set_state(&mut state, language, true, |told| {
                told.status = SrServerStatus::Starting;
                told.server_version = program.version.clone();
            });
            let id = state.number();
            let notified = Arc::downgrade(self);
            let exited = Arc::downgrade(self);
            let lsp = LspProcess::spawn(
                &self.runtime,
                &program.command,
                Box::new(move |method, params| {
                    if let Some(this) = notified.upgrade() {
                        this.notification(language, method, &params);
                    }
                }),
                Box::new(move |code, signal, stderr| {
                    if let Some(this) = exited.upgrade() {
                        this.exited(language, id, code, signal, &stderr);
                    }
                }),
            );
            let runtime = state.runtimes.get_mut(language);
            runtime.process = Some(Running {
                id,
                lsp: lsp.clone(),
            });
            runtime.stopping = false;
            lsp
        };
        let initialized = lsp
            .request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "clientInfo": { "name": "Muxus" },
                    "rootUri": null,
                    "capabilities": {
                        "textDocument": {
                            "synchronization": { "didSave": false },
                            "completion": { "completionItem": { "snippetSupport": true } },
                            "hover": { "contentFormat": ["markdown", "plaintext"] },
                            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                            "semanticTokens": {
                                "requests": { "full": true },
                                "tokenTypes": [],
                                "tokenModifiers": [],
                                "formats": ["relative"],
                            },
                        },
                        "workspace": { "semanticTokens": { "refreshSupport": true } },
                    },
                }),
                INITIALIZE_TIMEOUT,
            )
            .await;
        match initialized {
            Ok(result) => {
                lsp.notify("initialized", json!({}));
                let token_types: Option<Vec<String>> = result
                    .pointer("/capabilities/semanticTokensProvider/legend/tokenTypes")
                    .and_then(|types| serde_json::from_value(types.clone()).ok());
                let mut state = self.lock();
                self.set_state(&mut state, language, true, |told| {
                    told.status = SrServerStatus::Running;
                    if token_types.is_some() {
                        told.token_types = token_types;
                    }
                    if program.message.is_some() {
                        told.message = program.message.clone();
                    }
                });
            }
            Err(error) => {
                lsp.kill();
                let mut state = self.lock();
                self.set_state(&mut state, language, true, |told| {
                    told.status = SrServerStatus::Failed;
                    told.message = Some(error.0);
                });
                return None;
            }
        }
        // A file without a release in its header is checked against the newest models on disk,
        // or else the newest Nokia published, which is then offered. srpls checks open files
        // again when the default changes, so only the list on disk is waited for.
        let installed = installed_versions(language, self.home())
            .await
            .into_iter()
            .next();
        let none_installed = installed.is_none();
        set_default_version(&lsp, installed).await;
        {
            let mut state = self.lock();
            for document in &mut state.documents {
                if document.language == language {
                    send_open(&lsp, document);
                }
            }
        }
        if none_installed {
            let catalog = self.catalog.clone();
            let lsp = lsp.clone();
            self.runtime.spawn(async move {
                let newest = catalog.available(language).await.into_iter().next();
                set_default_version(&lsp, newest).await;
            });
        }
        Some(lsp)
    }

    /// There is no program to start: say why, unless it is being downloaded just now.
    fn cannot_start(&self, language: SrLanguageId, status: SrServerStatus) -> Option<LspProcess> {
        let mut state = self.lock();
        if state.runtimes.get(language).state.status != SrServerStatus::Installing {
            self.set_state(&mut state, language, true, |told| told.status = status);
        }
        None
    }

    fn exited(
        self: &Arc<Self>,
        language: SrLanguageId,
        id: u64,
        code: Option<i32>,
        signal: Option<String>,
        stderr: &str,
    ) {
        let mut state = self.lock();
        let runtime = state.runtimes.get_mut(language);
        if runtime
            .process
            .as_ref()
            .is_none_or(|running| running.id != id)
        {
            return;
        }
        runtime.process = None;
        runtime.ready = None;
        let stopping = runtime.stopping;
        for uri in state.uris_of(language) {
            let Some(document) = state.document(&uri) else {
                continue;
            };
            document.opened = false;
            let (session, doc) = (document.session, document.doc.clone());
            // The next srpls reads the models again before it checks anything.
            let loaded = document.state.models_loaded == Some(true);
            state.send(
                session,
                SrLanguageServerMessage::Diagnostics {
                    doc,
                    diagnostics: Vec::new(),
                },
            );
            if loaded {
                self.update_document(&mut state, &uri, |told| told.loading_models = Some(true));
            }
        }
        if stopping || state.closed {
            self.set_state(&mut state, language, true, |told| {
                told.status = SrServerStatus::Stopped;
            });
            return;
        }
        let how = signal.unwrap_or_else(|| match code {
            Some(code) => format!("exit code {code}"),
            None => "exit code null".to_string(),
        });
        let message = match reason_in(stderr) {
            Some(reason) => format!("srpls stopped ({how}): {}", utf16_prefix(reason, 300)),
            None => format!("srpls stopped ({how})."),
        };
        tracing::warn!(language = language.as_str(), ?code, "{message}");
        state
            .runtimes
            .get_mut(language)
            .restarts
            .push(Instant::now());
        self.set_state(&mut state, language, true, |told| {
            told.status = SrServerStatus::Failed;
            told.message = Some(message);
        });
        if state.has_documents(language) && state.runtimes.get_mut(language).may_restart() {
            let this = Arc::downgrade(self);
            self.runtime.spawn(async move {
                tokio::time::sleep(RESTART_DELAY).await;
                if let Some(this) = this.upgrade() {
                    drop(this.ensure_running(language));
                }
            });
        }
    }

    async fn restart(self: &Arc<Self>, language: SrLanguageId) {
        let lsp = {
            let mut state = self.lock();
            // Restart also tries a failed download of a newer srpls again.
            state.update_failure = None;
            let runtime = state.runtimes.get_mut(language);
            runtime.restarts.clear();
            let lsp = runtime
                .process
                .as_ref()
                .map(|running| running.lsp.clone())
                .filter(LspProcess::alive);
            if lsp.is_some() {
                runtime.stopping = true;
            }
            lsp
        };
        if let Some(lsp) = lsp {
            lsp.stop(STOP_GRACE).await;
        }
        let ready = {
            let mut state = self.lock();
            if state.runtimes.get(language).state.status == SrServerStatus::Failed {
                self.set_state(&mut state, language, true, |told| {
                    told.status = SrServerStatus::Stopped;
                });
            }
            state
                .has_documents(language)
                .then(|| self.ensure_running_in(&mut state, language))
        };
        if let Some(ready) = ready {
            ready.await;
        }
    }

    fn notification(self: &Arc<Self>, language: SrLanguageId, method: &str, params: &Value) {
        let mut state = self.lock();
        if method == "workspace/semanticTokens/refresh" {
            let sessions: Vec<u64> = state.sessions.keys().copied().collect();
            for session in sessions {
                let has = state
                    .documents
                    .iter()
                    .any(|document| document.session == session && document.language == language);
                if has {
                    state.send(session, SrLanguageServerMessage::Refresh { language });
                }
            }
            return;
        }
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return;
        };
        let Some(document) = state.document(uri) else {
            return;
        };
        let text = |name: &str| {
            params
                .get(name)
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let format = params
            .get("format")
            .and_then(Value::as_str)
            .and_then(SrConfigFormat::parse);
        match method {
            "textDocument/publishDiagnostics" => {
                let (session, doc) = (document.session, document.doc.clone());
                state.send(
                    session,
                    SrLanguageServerMessage::Diagnostics {
                        doc,
                        diagnostics: diagnostics_of(params.get("diagnostics")),
                    },
                );
            }
            "srpls/formatDetected" => {
                if format.is_some() {
                    self.update_document(&mut state, uri, |told| told.format = format);
                }
            }
            "srpls/versionDetected" => {
                let loaded = params.get("modelsLoaded") == Some(&Value::Bool(true));
                self.update_document(&mut state, uri, |told| {
                    if format.is_some() {
                        told.format = format;
                    }
                    told.version = text("version");
                    told.loaded_version = text("loadedVersion");
                    told.platform = text("platform");
                    told.models_loaded = Some(loaded);
                    told.models_missing = Some(false);
                    told.download_version = None;
                    told.finding_models = None;
                    told.loading_models = None;
                });
            }
            "srpls/modelsNotFound" => {
                let version = params
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.update_document(&mut state, uri, |told| {
                    told.models_missing = Some(true);
                    told.loading_models = None;
                    told.finding_models = (!version.is_empty()).then_some(true);
                });
                if version.is_empty() {
                    return;
                }
                let this = self.clone();
                let uri = uri.to_string();
                self.runtime.spawn(async move {
                    let available = this.catalog.available(language).await;
                    let download_version = nearest_version(&version, &available);
                    let mut state = this.lock();
                    let still_missing = state
                        .document(&uri)
                        .is_some_and(|document| document.state.models_missing == Some(true));
                    if still_missing {
                        this.update_document(&mut state, &uri, |told| {
                            told.download_version = download_version;
                            told.finding_models = None;
                        });
                    }
                });
            }
            _ => {}
        }
    }

    /// Change what a window is told of a document; the same state twice is sent once.
    fn update_document(
        &self,
        state: &mut State,
        uri: &str,
        patch: impl FnOnce(&mut SrDocumentState),
    ) {
        let Some(document) = state.document(uri) else {
            return;
        };
        let mut next = document.state.clone();
        patch(&mut next);
        if next == document.state {
            return;
        }
        document.state = next.clone();
        let (session, doc) = (document.session, document.doc.clone());
        state.send(
            session,
            SrLanguageServerMessage::Document { doc, state: next },
        );
    }

    async fn setup(
        self: &Arc<Self>,
        language: SrLanguageId,
        version: Option<String>,
    ) -> Result<(), SrError> {
        if matches!(self.program(language).await, Program::Missing) {
            let install = self.install(language, None);
            // The models a file needs are chosen from Nokia's releases once srpls reports them
            // missing: read the list while the program downloads.
            if version.is_none() {
                let catalog = self.catalog.clone();
                self.runtime.spawn(async move {
                    catalog.available(language).await;
                });
            }
            if let Err(error) = install.await {
                let mut state = self.lock();
                self.set_state(&mut state, language, false, |told| {
                    told.status = SrServerStatus::Missing;
                    told.message = Some(error.0.clone());
                    told.download = None;
                });
                return Err(error);
            }
            let mut state = self.lock();
            self.set_state(&mut state, language, false, |told| {
                told.status = SrServerStatus::Stopped;
                told.download = None;
            });
            for other in SrLanguageId::ALL {
                if state.runtimes.get(other).state.status == SrServerStatus::Missing {
                    self.set_state(&mut state, other, true, |told| {
                        told.status = SrServerStatus::Stopped;
                        told.message = None;
                    });
                }
                if state.has_documents(other) {
                    drop(self.ensure_running_in(&mut state, other));
                }
            }
        }
        let Some(version) = version else {
            return Ok(());
        };
        let progress: OnProgress = {
            let this = self.clone();
            Arc::new(move |download: SrDownloadProgress| {
                let mut state = this.lock();
                this.set_state(&mut state, language, false, |told| {
                    told.download = Some(download)
                });
            })
        };
        let downloaded = match self
            .catalog
            .download(language, &version, Some(progress))
            .await
        {
            Ok(downloaded) => downloaded,
            Err(error) => {
                let mut state = self.lock();
                self.set_state(&mut state, language, false, |told| {
                    told.download = None;
                    told.message = Some(format!("YANG models: {error}"));
                });
                return Err(error);
            }
        };
        {
            let mut state = self.lock();
            self.set_state(&mut state, language, false, |told| {
                told.download = None;
                told.message = None;
            });
        }
        let Some(lsp) = self.ensure_running(language).await else {
            return Ok(());
        };
        let uris = self.lock().uris_of(language);
        for uri in uris {
            {
                let mut state = self.lock();
                let Some(document) = state.document(&uri) else {
                    continue;
                };
                let told = &document.state;
                if told.models_missing != Some(true) && told.models_loaded == Some(true) {
                    continue;
                }
                if let Some(wanted) = &told.version
                    && nearest_version(wanted, std::slice::from_ref(&downloaded)).as_ref()
                        != Some(&downloaded)
                {
                    continue;
                }
                self.update_document(&mut state, &uri, |told| {
                    told.models_missing = Some(false);
                    told.download_version = None;
                    told.loading_models = Some(true);
                });
            }
            let _ = lsp
                .request(
                    "workspace/executeCommand",
                    json!({ "command": "srpls.reloadVersion", "arguments": [uri] }),
                    REQUEST_TIMEOUT,
                )
                .await;
            // srpls reports the version before it answers; an empty file reports nothing.
            let mut state = self.lock();
            self.update_document(&mut state, &uri, |told| {
                if told.loading_models == Some(true) {
                    told.loading_models = None;
                }
            });
        }
        Ok(())
    }

    /// Answer a window's question. The document is looked up at once, as the TypeScript does
    /// before its first await; the answer is the future.
    fn call(
        self: &Arc<Self>,
        session: u64,
        call: SrLanguageCall,
    ) -> impl Future<Output = Result<Value, SrError>> + Send + 'static {
        let this = self.clone();
        let document = call_document(&call).map(|doc| {
            let state = self.lock();
            let uri = state
                .sessions
                .get(&session)
                .and_then(|entry| entry.documents.get(doc));
            uri.and_then(|uri| {
                let document = state
                    .documents
                    .iter()
                    .find(|document| &document.uri == uri)?;
                Some((document.uri.clone(), document.language))
            })
        });
        async move {
            let (uri, language) = match (&call, document) {
                (SrLanguageCall::Versions { language }, _) => {
                    let (available, installed) = tokio::join!(
                        this.catalog.available(*language),
                        installed_versions(*language, this.home())
                    );
                    return Ok(json!(SrVersions {
                        available,
                        installed
                    }));
                }
                (SrLanguageCall::Platforms { language }, _) => {
                    let Some(lsp) = this.ensure_running(*language).await else {
                        return Ok(json!([]));
                    };
                    return execute(&lsp, "srpls.knownPlatforms", json!([])).await;
                }
                (_, Some(Some(document))) => document,
                _ => return Err(SrError::new("That file is not open.")),
            };
            let Some(lsp) = this.ensure_running(language).await else {
                return Err(SrError::new("The language server is not running."));
            };
            let text = {
                let mut state = this.lock();
                let Some(document) = state.document(&uri) else {
                    return Err(SrError::new("That file is not open."));
                };
                send_open(&lsp, document);
                document.text.clone()
            };
            let text_document = json!({ "uri": uri });
            let ask = |method: &'static str, params: Value| {
                let lsp = lsp.clone();
                async move { lsp.request(method, params, REQUEST_TIMEOUT).await }
            };
            match call {
                SrLanguageCall::Completion { position, .. } => {
                    ask(
                        "textDocument/completion",
                        json!({ "textDocument": text_document, "position": position }),
                    )
                    .await
                }
                SrLanguageCall::Hover { position, .. } => {
                    ask(
                        "textDocument/hover",
                        json!({ "textDocument": text_document, "position": position }),
                    )
                    .await
                }
                SrLanguageCall::Symbols { .. } => {
                    ask(
                        "textDocument/documentSymbol",
                        json!({ "textDocument": text_document }),
                    )
                    .await
                }
                SrLanguageCall::Folding { .. } => {
                    ask(
                        "textDocument/foldingRange",
                        json!({ "textDocument": text_document }),
                    )
                    .await
                }
                SrLanguageCall::Format {
                    tab_size,
                    insert_spaces,
                    ..
                } => {
                    ask(
                        "textDocument/formatting",
                        json!({
                            "textDocument": text_document,
                            "options": { "tabSize": tab_size, "insertSpaces": insert_spaces },
                        }),
                    )
                    .await
                }
                SrLanguageCall::SemanticTokens { .. } => {
                    ask(
                        "textDocument/semanticTokens/full",
                        json!({ "textDocument": text_document }),
                    )
                    .await
                }
                SrLanguageCall::Convert { cursor_line, .. } => {
                    execute(&lsp, "srpls.convert", json!([uri, text, cursor_line])).await
                }
                SrLanguageCall::SetVersion { version, .. } => {
                    execute(&lsp, "srpls.setVersion", json!([uri, version])).await
                }
                SrLanguageCall::SetPlatform { platform, .. } => {
                    execute(&lsp, "srpls.setPlatform", json!([uri, platform])).await
                }
                SrLanguageCall::GotoPath { path, .. } => {
                    execute(&lsp, "srpls.gotoPath", json!([uri, text, path])).await
                }
                SrLanguageCall::DocumentPaths { .. } => {
                    execute(&lsp, "srpls.documentPaths", json!([uri, text])).await
                }
                SrLanguageCall::Inventory { .. } => {
                    execute(&lsp, "srpls.inventory", json!([uri, text, language])).await
                }
                SrLanguageCall::Platforms { .. } | SrLanguageCall::Versions { .. } => {
                    Ok(Value::Null)
                }
            }
        }
    }

    async fn status(&self) -> SrLanguageStatus {
        let program = self.program(SrLanguageId::Sros).await;
        let mut models = SrPerLanguage::<Vec<SrInstalledModels>>::default();
        let mut running = SrPerLanguage::<Option<SrRunningServer>>::default();
        for language in SrLanguageId::ALL {
            for version in installed_versions(language, self.home()).await {
                let bytes =
                    directory_bytes(&model_directory(language, &version, self.home())).await;
                models
                    .get_mut(language)
                    .push(SrInstalledModels { version, bytes });
            }
            let pid = {
                let state = self.lock();
                let process = state.runtimes.get(language).process.as_ref();
                process
                    .filter(|running| running.lsp.alive())
                    .and_then(|running| running.lsp.pid())
            };
            if let Some(pid) = pid {
                *running.get_mut(language) = Some(SrRunningServer {
                    pid,
                    memory_bytes: process_memory(pid).await,
                });
            }
        }
        SrLanguageStatus {
            server_version: SRPLS_VERSION.to_string(),
            server_installed: matches!(program, Program::Ready(_)),
            previous_version: match program {
                Program::Outdated(previous) => Some(previous.version),
                _ => None,
            },
            supported: self.asset().is_some() || self.override_path().is_some(),
            models_directory: srpls_home(self.home()).to_string_lossy().into_owned(),
            models,
            running,
        }
    }
}

/// The document a question is about.
fn call_document(call: &SrLanguageCall) -> Option<&String> {
    match call {
        SrLanguageCall::Completion { doc, .. }
        | SrLanguageCall::Hover { doc, .. }
        | SrLanguageCall::Symbols { doc }
        | SrLanguageCall::Folding { doc }
        | SrLanguageCall::Format { doc, .. }
        | SrLanguageCall::SemanticTokens { doc }
        | SrLanguageCall::Convert { doc, .. }
        | SrLanguageCall::SetVersion { doc, .. }
        | SrLanguageCall::SetPlatform { doc, .. }
        | SrLanguageCall::GotoPath { doc, .. }
        | SrLanguageCall::DocumentPaths { doc }
        | SrLanguageCall::Inventory { doc } => Some(doc),
        SrLanguageCall::Platforms { .. } | SrLanguageCall::Versions { .. } => None,
    }
}

/// Tell a server of a document, once. A server that has stopped is told nothing: the document
/// stays to be opened in the one started next.
fn send_open(lsp: &LspProcess, document: &mut OpenDocument) {
    if document.opened || !lsp.alive() {
        return;
    }
    document.opened = true;
    lsp.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {
                "uri": document.uri,
                "languageId": document.language,
                "version": document.version,
                "text": document.text,
            },
        }),
    );
}

async fn execute(lsp: &LspProcess, command: &str, arguments: Value) -> Result<Value, SrError> {
    lsp.request(
        "workspace/executeCommand",
        json!({ "command": command, "arguments": arguments }),
        REQUEST_TIMEOUT,
    )
    .await
}

/// The release files without one in their header are checked against.
async fn set_default_version(lsp: &LspProcess, version: Option<String>) {
    if let Some(version) = version
        && lsp.alive()
    {
        let _ = execute(lsp, "srpls.setDefaultVersion", json!([version])).await;
    }
}

/// One window's socket: its documents and its questions. Closing it, or letting go of it,
/// closes its documents.
pub struct SrLanguageSession {
    service: Arc<Inner>,
    id: u64,
    closed: AtomicBool,
}

impl std::fmt::Debug for SrLanguageSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrLanguageSession")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl SrLanguageSession {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Take a message of the window. Never waits: what takes time runs on the service's
    /// runtime and answers through the session's sink.
    pub fn handle(&self, message: SrLanguageClientMessage) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        let service = &self.service;
        let session = self.id;
        match message {
            SrLanguageClientMessage::Open {
                doc,
                language,
                text,
            } => service.open(session, doc, language, text),
            SrLanguageClientMessage::Change { doc, text } => service.change(session, &doc, text),
            SrLanguageClientMessage::Close { doc } => service.close(session, &doc),
            SrLanguageClientMessage::Call { id, call } => {
                let answer = service.call(session, call);
                let service = Arc::downgrade(service);
                self.service.runtime.spawn(async move {
                    let message = match answer.await {
                        Ok(result) => SrLanguageServerMessage::Result {
                            id,
                            result: Some(result),
                            error: None,
                        },
                        Err(error) => SrLanguageServerMessage::Result {
                            id,
                            result: None,
                            error: Some(error.0),
                        },
                    };
                    if let Some(service) = service.upgrade() {
                        service.lock().send(session, message);
                    }
                });
            }
            SrLanguageClientMessage::Setup { language, version } => {
                let service = service.clone();
                self.service.runtime.spawn(async move {
                    // Failures reach every window through the language's state.
                    let _ = service.setup(language, version).await;
                });
            }
            SrLanguageClientMessage::Restart { language } => {
                let service = service.clone();
                self.service.runtime.spawn(async move {
                    service.restart(language).await;
                });
            }
        }
    }

    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.service.drop_session(self.id);
    }
}

impl Drop for SrLanguageSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_sentence_of_an_error() {
        assert_eq!(sentence("  connection reset "), "Connection reset.");
        assert_eq!(
            sentence("GitHub answered 503 for srpls."),
            "GitHub answered 503 for srpls."
        );
        assert_eq!(sentence("really?"), "Really?");
    }

    #[test]
    fn finds_why_srpls_stopped() {
        let panic = "2026/12/13 12:00:00 INFO loading models\npanic: runtime error: index out of range [3] with length 3\n\ngoroutine 1 [running]:\n/src/yang/load.go:42\n";
        assert_eq!(
            reason_in(panic),
            Some("panic: runtime error: index out of range [3] with length 3")
        );
        assert_eq!(
            reason_in("time=1 level=INFO msg=start\nError: unknown flag --nos\n"),
            Some("Error: unknown flag --nos")
        );
        assert_eq!(
            reason_in("2026 INFO only\n/src/main.go:1\ngoroutine 7\n"),
            None
        );
        assert_eq!(reason_in(""), None);
        assert_eq!(
            reason_in("fatal error: out of memory\nruntime stack:\n"),
            Some("fatal error: out of memory")
        );
    }

    #[test]
    fn keeps_position_severity_and_message_of_a_diagnostic() {
        let raw = json!([
            {
                "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 9 } },
                "severity": 1,
                "source": "srpls",
                "code": "unknown-path",
                "message": "Unknown path element 'bogus'",
            },
            { "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }, "message": "no severity" },
            { "message": "no range" },
            { "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } }, "message": 5 },
            "not an object",
        ]);
        let diagnostics = diagnostics_of(Some(&raw));
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].severity, Some(1));
        assert_eq!(diagnostics[0].range.end.character, 9);
        assert_eq!(diagnostics[1].severity, None);
        assert!(diagnostics_of(Some(&json!({}))).is_empty());
        assert!(diagnostics_of(None).is_empty());
    }

    #[test]
    fn runs_srpls_with_another_home() {
        let env = environment_with_home(Path::new("/scratch/home"));
        let homes: Vec<_> = env.iter().filter(|(name, _)| name == "HOME").collect();
        assert_eq!(homes.len(), 1);
        assert_eq!(homes[0].1, "/scratch/home");
        assert!(
            env.iter()
                .any(|(name, value)| name == "USERPROFILE" && value == "/scratch/home")
        );
    }
}
