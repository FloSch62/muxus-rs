//! Opening a saved web page in a browser of the computer instead of a Muxus tab
//! (`electron/src/web-browser.ts`). A page reached directly is handed to the default browser
//! like any link. A page behind an SSH gateway needs a browser that can be given a proxy for
//! one profile: the Chromium family takes it on the command line, Firefox reads it from the
//! profile. Such a browser is started with a profile folder Muxus keeps for the page, never
//! the person's own profile: a browser that is already running ignores proxy settings handed
//! to it. Safari only knows the system-wide proxy, so it cannot show a page behind a gateway.

mod default_name;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use muxus_core::web_pages::{WebPageBrowserFailure, WebPageBrowserResult};
use serde_json::Value;

pub use default_name::{default_browser_name, windows_prog_id_name};

use crate::request::{is_forward_id, is_proxy, is_window_key, is_window_url, proxy_port};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserFamily {
    Chromium,
    Firefox,
}

/// A browser of this computer that a page can be opened in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageBrowser {
    pub id: &'static str,
    /// Short name for buttons: "Chrome", "Edge", "Firefox".
    pub name: &'static str,
    pub family: BrowserFamily,
    /// The executable to start.
    pub path: String,
}

/// What the OS calls a browser: an app name or a desktop entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameMatch {
    /// `/google[\s._-]*chrome/i` and `/microsoft[\s._-]*edge|msedge/i`: two words with
    /// whatever separates them, or the other spelling.
    Words(&'static str, &'static str, Option<&'static str>),
    /// `/brave/i`: the word anywhere.
    Word(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownBrowser {
    pub id: &'static str,
    pub name: &'static str,
    pub family: BrowserFamily,
    /// Matches what the OS calls the browser: an app name or a desktop entry.
    matches: NameMatch,
    /// Commands on PATH.
    pub linux: &'static [&'static str],
    /// Executables below an Applications folder.
    pub mac: &'static [&'static str],
    /// Executables below Program Files or the user's local app data.
    pub windows: &'static [&'static str],
}

impl KnownBrowser {
    /// Whether `name` is what the OS calls this browser.
    pub fn is_named(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        match self.matches {
            NameMatch::Word(word) => name.contains(word),
            NameMatch::Words(first, second, other) => {
                other.is_some_and(|other| name.contains(other))
                    || name.match_indices(first).any(|(at, _)| {
                        name[at + first.len()..]
                            .trim_start_matches(|c: char| {
                                muxus_core::js::is_js_whitespace(c) || matches!(c, '.' | '_' | '-')
                            })
                            .starts_with(second)
                    })
            }
        }
    }
}

/// Browsers that can be given a proxy for one profile, most common first.
pub const KNOWN_BROWSERS: &[KnownBrowser] = &[
    KnownBrowser {
        id: "chrome",
        name: "Chrome",
        family: BrowserFamily::Chromium,
        matches: NameMatch::Words("google", "chrome", None),
        linux: &["google-chrome", "google-chrome-stable"],
        mac: &["Google Chrome.app/Contents/MacOS/Google Chrome"],
        windows: &["Google/Chrome/Application/chrome.exe"],
    },
    KnownBrowser {
        id: "edge",
        name: "Edge",
        family: BrowserFamily::Chromium,
        matches: NameMatch::Words("microsoft", "edge", Some("msedge")),
        linux: &["microsoft-edge", "microsoft-edge-stable"],
        mac: &["Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
        windows: &["Microsoft/Edge/Application/msedge.exe"],
    },
    KnownBrowser {
        id: "brave",
        name: "Brave",
        family: BrowserFamily::Chromium,
        matches: NameMatch::Word("brave"),
        linux: &["brave-browser", "brave"],
        mac: &["Brave Browser.app/Contents/MacOS/Brave Browser"],
        windows: &["BraveSoftware/Brave-Browser/Application/brave.exe"],
    },
    KnownBrowser {
        id: "vivaldi",
        name: "Vivaldi",
        family: BrowserFamily::Chromium,
        matches: NameMatch::Word("vivaldi"),
        linux: &["vivaldi", "vivaldi-stable"],
        mac: &["Vivaldi.app/Contents/MacOS/Vivaldi"],
        windows: &["Vivaldi/Application/vivaldi.exe"],
    },
    KnownBrowser {
        id: "chromium",
        name: "Chromium",
        family: BrowserFamily::Chromium,
        matches: NameMatch::Word("chromium"),
        linux: &["chromium", "chromium-browser"],
        mac: &["Chromium.app/Contents/MacOS/Chromium"],
        windows: &["Chromium/Application/chrome.exe"],
    },
    KnownBrowser {
        id: "firefox",
        name: "Firefox",
        family: BrowserFamily::Firefox,
        matches: NameMatch::Word("firefox"),
        linux: &["firefox"],
        mac: &["Firefox.app/Contents/MacOS/firefox"],
        windows: &["Mozilla Firefox/firefox.exe"],
    },
];

/// The system a search looks at (`NodeJS.Platform`, as far as browsers differ).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPlatform {
    Linux,
    Mac,
    Windows,
}

impl SearchPlatform {
    /// The system this build runs on; anything that is neither macOS nor Windows is searched
    /// like Linux, along PATH.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            SearchPlatform::Mac
        } else if cfg!(windows) {
            SearchPlatform::Windows
        } else {
            SearchPlatform::Linux
        }
    }
}

/// Where and how browsers are looked for (`BrowserSearch`).
pub trait BrowserSearch {
    fn platform(&self) -> SearchPlatform;
    fn env(&self, name: &str) -> Option<String>;
    fn home(&self) -> String;
    /// Whether a path is a file that can be started.
    fn is_executable(&self, file: &str) -> bool;
    /// The start of a file as text, for telling a launcher script from a program.
    fn read_head(&self, file: &str) -> Option<String>;
    fn real_path(&self, file: &str) -> String;
}

/// This computer (`systemSearch`), with the environment a browser would be started in.
#[derive(Debug, Clone, Default)]
pub struct SystemSearch {
    /// Replaces the process's own environment: the login shell's PATH can differ from it.
    pub env: Option<HashMap<String, String>>,
}

impl BrowserSearch for SystemSearch {
    fn platform(&self) -> SearchPlatform {
        SearchPlatform::current()
    }

    fn env(&self, name: &str) -> Option<String> {
        match &self.env {
            Some(env) => env.get(name).cloned(),
            None => std::env::var(name).ok(),
        }
    }

    fn home(&self) -> String {
        let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        self.env(name).unwrap_or_default()
    }

    fn is_executable(&self, file: &str) -> bool {
        let Ok(metadata) = std::fs::metadata(file) else {
            return false;
        };
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    fn read_head(&self, file: &str) -> Option<String> {
        use std::io::Read;
        let mut buffer = vec![0u8; 4096];
        let read = std::fs::File::open(file).ok()?.read(&mut buffer).ok()?;
        buffer.truncate(read);
        Some(String::from_utf8_lossy(&buffer).into_owned())
    }

    fn real_path(&self, file: &str) -> String {
        std::fs::canonicalize(file)
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
            .unwrap_or_else(|| file.to_owned())
    }
}

/// `/\bsnap run\b/`.
fn runs_snap(head: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    head.match_indices("snap run").any(|(at, found)| {
        let before = head[..at].chars().next_back();
        let after = head[at + found.len()..].chars().next();
        !before.is_some_and(word) && !after.is_some_and(word)
    })
}

/// A browser packaged as a snap is confined to its own folders and cannot read a profile
/// Muxus keeps elsewhere. Its command is the snap launcher, or a script that calls it.
fn is_confined(file: &str, search: &dyn BrowserSearch) -> bool {
    let real = search.real_path(file);
    if real == "snap"
        || real.ends_with("/snap")
        || real.starts_with("/snap/")
        || real.starts_with("/var/lib/snapd/")
    {
        return true;
    }
    search.read_head(&real).is_some_and(|head| {
        head.starts_with("#!") && (head.contains("/snap/bin/") || runs_snap(&head))
    })
}

/// `path.posix.join(root, file)` for a root that is a folder's path.
fn posix_join(root: &str, file: &str) -> String {
    let root = root.trim_end_matches('/');
    format!("{root}/{file}")
}

fn candidates(browser: &KnownBrowser, search: &dyn BrowserSearch) -> Vec<String> {
    match search.platform() {
        SearchPlatform::Mac => [
            "/Applications".to_owned(),
            posix_join(&search.home(), "Applications"),
        ]
        .iter()
        .flat_map(|root| browser.mac.iter().map(move |file| posix_join(root, file)))
        .collect(),
        SearchPlatform::Windows => ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .iter()
            .filter_map(|name| search.env(name).filter(|root| !root.is_empty()))
            .flat_map(|root| {
                browser.windows.iter().map(move |file| {
                    format!(
                        "{}\\{}",
                        root.trim_end_matches('\\'),
                        file.replace('/', "\\")
                    )
                })
            })
            .collect(),
        SearchPlatform::Linux => {
            let path = search.env("PATH").unwrap_or_default();
            let folders: Vec<&str> = path
                .split(':')
                .filter(|folder| !folder.is_empty())
                .collect();
            browser
                .linux
                .iter()
                .flat_map(|command| {
                    folders
                        .iter()
                        .map(move |folder| posix_join(folder, command))
                })
                .collect()
        }
    }
}

/// The known browsers installed on this computer, in the order of [`KNOWN_BROWSERS`].
pub fn installed_browsers(search: &dyn BrowserSearch) -> Vec<PageBrowser> {
    KNOWN_BROWSERS
        .iter()
        .filter_map(|browser| {
            let file = candidates(browser, search).into_iter().find(|candidate| {
                search.is_executable(candidate)
                    && (search.platform() != SearchPlatform::Linux
                        || !is_confined(candidate, search))
            })?;
            Some(PageBrowser {
                id: browser.id,
                name: browser.name,
                family: browser.family,
                path: file,
            })
        })
        .collect()
}

/// The known browser the OS names as its default (`Google Chrome`,
/// `firefox_firefox.desktop`), if any.
pub fn known_browser_named(name: Option<&str>) -> Option<&'static KnownBrowser> {
    let name = name.filter(|name| !name.is_empty())?;
    KNOWN_BROWSERS.iter().find(|browser| browser.is_named(name))
}

/// The browser that shows a page behind a gateway: the default browser when it can take a
/// proxy and is installed where Muxus can start it, else the first installed one that can.
pub fn gateway_browser<'a>(
    default_name: Option<&str>,
    installed: &'a [PageBrowser],
) -> Option<&'a PageBrowser> {
    let preferred = known_browser_named(default_name);
    installed
        .iter()
        .find(|browser| preferred.is_some_and(|preferred| preferred.id == browser.id))
        .or(installed.first())
}

/// The proxy of a Firefox profile. `user.js` is read at every start and wins over what the
/// profile saved, so the port of this run replaces the last one.
pub fn firefox_proxy_prefs(proxy: &str) -> String {
    let port = proxy_port(proxy).unwrap_or(0);
    let prefs: [(&str, Value); 11] = [
        ("network.proxy.type", 1.into()),
        ("network.proxy.socks", "127.0.0.1".into()),
        ("network.proxy.socks_port", port.into()),
        ("network.proxy.socks_version", 5.into()),
        // Names resolve on the gateway, like every request.
        ("network.proxy.socks_remote_dns", true.into()),
        ("network.proxy.socks5_remote_dns", true.into()),
        // `localhost` means the gateway, for a page served on its loopback interface.
        ("network.proxy.no_proxies_on", "".into()),
        ("network.proxy.allow_hijacking_localhost", true.into()),
        ("browser.shell.checkDefaultBrowser", false.into()),
        ("browser.aboutwelcome.enabled", false.into()),
        (
            "datareporting.policy.dataSubmissionPolicyBypassNotification",
            true.into(),
        ),
    ];
    prefs
        .iter()
        .map(|(name, value)| format!("user_pref({}, {value});\n", Value::from(*name)))
        .collect()
}

/// What starts a browser on `url`; with a proxy, through it and in the page's own profile
/// folder.
pub fn browser_arguments(
    family: BrowserFamily,
    profile_dir: &str,
    url: &str,
    proxy: Option<&str>,
) -> Vec<String> {
    if family == BrowserFamily::Firefox {
        return vec!["--profile".into(), profile_dir.into(), url.into()];
    }
    let mut arguments = vec![format!("--user-data-dir={profile_dir}")];
    if let Some(proxy) = proxy {
        arguments.push(format!("--proxy-server={proxy}"));
        arguments.push("--proxy-bypass-list=<-loopback>".into());
    }
    arguments.extend([
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        url.into(),
    ]);
    arguments
}

/// A browser that was started.
pub trait BrowserProcess: Send + 'static {
    /// Waits until the browser has ended; the error when it could not be run after all.
    fn wait(&mut self) -> Option<String>;
    /// What ends the browser, from any thread.
    fn stopper(&self) -> Box<dyn Fn() + Send + Sync>;
}

/// The environment a browser starts in; `None` is the app's own.
pub type BrowserEnvironment = Option<HashMap<String, String>>;

type Start = dyn Fn(&str, &[String], &BrowserEnvironment) -> std::io::Result<Box<dyn BrowserProcess>>
    + Send
    + Sync;

struct SystemProcess {
    child: Arc<Mutex<Child>>,
}

impl BrowserProcess for SystemProcess {
    fn wait(&mut self) -> Option<String> {
        // Polled, so that the browser can be ended from another thread meanwhile.
        loop {
            match lock(&self.child).try_wait() {
                Ok(Some(_)) => return None,
                Ok(None) => {}
                Err(error) => return Some(error.to_string()),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn stopper(&self) -> Box<dyn Fn() + Send + Sync> {
        let child = self.child.clone();
        Box::new(move || {
            let mut child = lock(&child);
            // As Node's `child.kill()`: the browser is asked to end, so it saves its profile.
            #[cfg(unix)]
            if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
                return;
            }
            let _ = child.kill();
        })
    }
}

/// `startBrowser`: the browser with nothing of Muxus's input or output.
fn start_browser(
    file: &str,
    arguments: &[String],
    environment: &BrowserEnvironment,
) -> std::io::Result<Box<dyn BrowserProcess>> {
    let mut command = Command::new(file);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(environment) = environment {
        command.env_clear().envs(environment);
    }
    let child = command.spawn()?;
    Ok(Box::new(SystemProcess {
        child: Arc::new(Mutex::new(child)),
    }))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// What [`PageBrowsers`] is made of. The defaults look at this computer.
pub struct PageBrowserOptions {
    /// Folder below which every page gets its browser profile.
    pub profile_root: PathBuf,
    pub stop_forward: Box<dyn Fn(&str) + Send + Sync>,
    pub installed: Box<dyn Fn() -> Vec<PageBrowser> + Send + Sync>,
    pub default_browser_name: Box<dyn Fn() -> Option<String> + Send + Sync>,
    /// The environment a browser starts in: the app's own, without what only suits the app.
    pub environment: Box<dyn Fn() -> BrowserEnvironment + Send + Sync>,
    pub start: Box<Start>,
    /// A browser that stops this soon handed the page to another process, or failed.
    pub settle: Duration,
}

impl PageBrowserOptions {
    /// The browsers of this computer, with profiles below `profile_root`.
    pub fn system(
        profile_root: impl Into<PathBuf>,
        stop_forward: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            profile_root: profile_root.into(),
            stop_forward: Box::new(stop_forward),
            installed: Box::new(|| installed_browsers(&SystemSearch::default())),
            default_browser_name: Box::new(|| default_browser_name(&None)),
            environment: Box::new(|| None),
            start: Box::new(start_browser),
            settle: Duration::from_millis(1_500),
        }
    }
}

struct RunningBrowser {
    serial: u64,
    browser: PageBrowser,
    profile_dir: String,
    forward_id: Option<String>,
    stop: Box<dyn Fn() + Send + Sync>,
}

struct Inner {
    options: PageBrowserOptions,
    running: Mutex<HashMap<String, RunningBrowser>>,
    next_serial: std::sync::atomic::AtomicU64,
}

/// The browsers Muxus started for pages behind a gateway, one per page. A browser owns its
/// page's proxy forward and stops it when it closes; Muxus closes the browsers it started
/// when it quits, since their route ends with it.
#[derive(Clone)]
pub struct PageBrowsers {
    inner: Arc<Inner>,
}

/// A page to open through a proxy (`PageBrowsers.open`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxiedPage {
    pub key: String,
    pub url: String,
    pub proxy: String,
    pub forward_id: Option<String>,
}

impl PageBrowsers {
    pub fn new(options: PageBrowserOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                options,
                running: Mutex::new(HashMap::new()),
                next_serial: std::sync::atomic::AtomicU64::new(1),
            }),
        }
    }

    /// What the OS calls its default browser: an app name, or a desktop entry on Linux.
    pub fn default_browser_name(&self) -> Option<String> {
        (self.inner.options.default_browser_name)()
    }

    /// The browser a page behind a gateway would open in, if this computer has one.
    pub fn browser(&self) -> Option<PageBrowser> {
        let installed = (self.inner.options.installed)();
        gateway_browser(self.default_browser_name().as_deref(), &installed).cloned()
    }

    /// Whether a browser Muxus started for this page is still open.
    pub fn is_running(&self, key: &str) -> bool {
        lock(&self.inner.running).contains_key(key)
    }

    fn start(&self, file: &str, arguments: &[String]) -> std::io::Result<Box<dyn BrowserProcess>> {
        (self.inner.options.start)(file, arguments, &(self.inner.options.environment)())
    }

    /// Hand another address to the browser already open for this page.
    pub fn reuse(&self, key: &str, url: &str) -> WebPageBrowserResult {
        let (browser, profile_dir) = {
            let running = lock(&self.inner.running);
            let Some(current) = running.get(key) else {
                return WebPageBrowserResult::refused(
                    WebPageBrowserFailure::NotRunning,
                    "The browser for this page is no longer open.",
                );
            };
            (current.browser.clone(), current.profile_dir.clone())
        };
        // With the profile already in use, the browser passes the address on and exits.
        match self.start(
            &browser.path,
            &browser_arguments(browser.family, &profile_dir, url, None),
        ) {
            Ok(mut process) => {
                // Nobody waits for it, but it must not be left a zombie.
                let _ = std::thread::Builder::new()
                    .name("page-browser-handoff".into())
                    .spawn(move || {
                        process.wait();
                    });
            }
            Err(error) => {
                return WebPageBrowserResult::refused(
                    WebPageBrowserFailure::Failed,
                    error.to_string(),
                );
            }
        }
        WebPageBrowserResult::Opened {
            browser: Some(browser.name.to_owned()),
        }
    }

    /// Start the page's browser on its proxy. The browser owns the forward from here on: it is
    /// stopped when the browser closes, or at once when the browser could not be started.
    /// Waits until the browser has settled, so call it off the window's thread.
    pub fn open(&self, request: &ProxiedPage) -> WebPageBrowserResult {
        let fail = |result: WebPageBrowserResult| {
            if let Some(forward_id) = &request.forward_id {
                (self.inner.options.stop_forward)(forward_id);
            }
            result
        };
        if self.is_running(&request.key) {
            // The open browser keeps its own route; this one is not needed.
            return fail(self.reuse(&request.key, &request.url));
        }
        let Some(browser) = self.browser() else {
            return fail(WebPageBrowserResult::refused(
                WebPageBrowserFailure::NoBrowser,
                "No browser that can be given a proxy was found. Chrome, Edge, Brave, Vivaldi, Chromium and Firefox can.",
            ));
        };
        let profile_path = self
            .inner
            .options
            .profile_root
            .join(browser.id)
            .join(&request.key);
        let profile_dir = profile_path.to_string_lossy().into_owned();
        let started = prepare_profile(&profile_path, &browser, &request.proxy).and_then(|()| {
            self.start(
                &browser.path,
                &browser_arguments(
                    browser.family,
                    &profile_dir,
                    &request.url,
                    Some(&request.proxy),
                ),
            )
        });
        let mut process = match started {
            Ok(process) => process,
            Err(error) => {
                return fail(WebPageBrowserResult::refused(
                    WebPageBrowserFailure::Failed,
                    error.to_string(),
                ));
            }
        };
        let serial = self
            .inner
            .next_serial
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        lock(&self.inner.running).insert(
            request.key.clone(),
            RunningBrowser {
                serial,
                browser: browser.clone(),
                profile_dir,
                forward_id: request.forward_id.clone(),
                stop: process.stopper(),
            },
        );
        let (ended_tx, ended_rx) = std::sync::mpsc::channel::<Option<String>>();
        let inner = self.inner.clone();
        let key = request.key.clone();
        let watch = move || {
            let error = process.wait();
            let ended = {
                let mut running = lock(&inner.running);
                match running.get(&key) {
                    Some(entry) if entry.serial == serial => running.remove(&key),
                    _ => None,
                }
            };
            if let Some(forward_id) = ended.and_then(|entry| entry.forward_id) {
                (inner.options.stop_forward)(&forward_id);
            }
            let _ = ended_tx.send(error);
        };
        if let Err(error) = std::thread::Builder::new()
            .name("page-browser".into())
            .spawn(watch)
        {
            let ended = lock(&self.inner.running).remove(&request.key);
            if let Some(entry) = ended {
                (entry.stop)();
            }
            return fail(WebPageBrowserResult::refused(
                WebPageBrowserFailure::Failed,
                error.to_string(),
            ));
        }
        match ended_rx.recv_timeout(self.inner.options.settle) {
            Ok(error) => WebPageBrowserResult::refused(
                WebPageBrowserFailure::Failed,
                error.unwrap_or_else(|| {
                    format!(
                        "{name} closed right away. If a {name} window for this page is still open from an earlier run of Muxus, close it and try again.",
                        name = browser.name
                    )
                }),
            ),
            Err(_) => WebPageBrowserResult::Opened {
                browser: Some(browser.name.to_owned()),
            },
        }
    }

    /// Close the browsers Muxus started; their routes end with the app.
    pub fn close_all(&self) {
        let running: Vec<RunningBrowser> = lock(&self.inner.running)
            .drain()
            .map(|(_, entry)| entry)
            .collect();
        for entry in running {
            if let Some(forward_id) = &entry.forward_id {
                (self.inner.options.stop_forward)(forward_id);
            }
            (entry.stop)();
        }
    }
}

/// The page's own profile folder, readable by this user only; a Firefox profile carries the
/// proxy.
fn prepare_profile(profile_dir: &Path, browser: &PageBrowser, proxy: &str) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(profile_dir)?;
    if browser.family == BrowserFamily::Firefox {
        let file = profile_dir.join("user.js");
        std::fs::write(&file, firefox_proxy_prefs(proxy))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// What a window asks for when it hands a page to a browser (`muxus:web:open-browser`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserHandOff {
    /// Hand the address to the browser that is open for the page.
    Reuse { key: String, url: String },
    /// Start the page's browser on its proxy.
    Proxied(ProxiedPage),
    /// The default browser shows it, like any link.
    Default { url: String },
}

/// Read a request to open a page in a browser. A request that cannot be honoured names the
/// forward that was started for it, so that it is stopped: nothing will use it now.
pub fn parse_browser_request(value: &Value) -> Result<BrowserHandOff, Option<String>> {
    let forward = crate::request::refused_forward_id(value);
    let refuse = || Err(forward.clone());
    let Some(key) = value
        .get("key")
        .and_then(Value::as_str)
        .filter(|key| is_window_key(key))
    else {
        return refuse();
    };
    let Some(url) = value
        .get("url")
        .and_then(Value::as_str)
        .filter(|url| muxus_core::js::utf16_len(url) <= 4096 && is_window_url(url))
    else {
        return refuse();
    };
    let proxy = match value.get("proxy") {
        None => None,
        Some(Value::String(proxy)) if is_proxy(proxy) => Some(proxy.clone()),
        Some(_) => return refuse(),
    };
    debug_assert!(forward.as_deref().is_none_or(is_forward_id));
    let (key, url) = (key.to_owned(), url.to_owned());
    if value.get("reuse") == Some(&Value::Bool(true)) {
        return Ok(BrowserHandOff::Reuse { key, url });
    }
    Ok(match proxy {
        Some(proxy) => BrowserHandOff::Proxied(ProxiedPage {
            key,
            url,
            proxy,
            forward_id: forward,
        }),
        None => BrowserHandOff::Default { url },
    })
}

/// The words for a request that was refused (`refuse` in `muxus:web:open-browser`).
pub fn refused_browser_request() -> WebPageBrowserResult {
    WebPageBrowserResult::refused(
        WebPageBrowserFailure::Invalid,
        "This page cannot be opened in a browser.",
    )
}

#[cfg(test)]
mod tests;
