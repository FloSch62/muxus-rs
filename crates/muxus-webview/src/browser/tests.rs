//! Port of tests/unit/electron/web-browser.test.ts.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::default_name::{mac_https_handler, windows_prog_id};
use super::*;

struct Search {
    platform: SearchPlatform,
    env: HashMap<&'static str, &'static str>,
    files: HashMap<&'static str, &'static str>,
    real: HashMap<&'static str, &'static str>,
}

impl Search {
    fn linux(files: &[(&'static str, &'static str)]) -> Self {
        Self {
            platform: SearchPlatform::Linux,
            env: HashMap::from([("PATH", "/usr/local/bin:/usr/bin")]),
            files: files.iter().copied().collect(),
            real: HashMap::new(),
        }
    }
}

impl BrowserSearch for Search {
    fn platform(&self) -> SearchPlatform {
        self.platform
    }
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).map(|value| (*value).to_owned())
    }
    fn home(&self) -> String {
        "/home/me".into()
    }
    fn is_executable(&self, file: &str) -> bool {
        self.files.contains_key(file)
    }
    fn read_head(&self, file: &str) -> Option<String> {
        self.files.get(file).map(|head| (*head).to_owned())
    }
    fn real_path(&self, file: &str) -> String {
        self.real.get(file).copied().unwrap_or(file).to_owned()
    }
}

fn chrome() -> PageBrowser {
    PageBrowser {
        id: "chrome",
        name: "Chrome",
        family: BrowserFamily::Chromium,
        path: "/usr/bin/google-chrome".into(),
    }
}

fn edge() -> PageBrowser {
    PageBrowser {
        id: "edge",
        name: "Edge",
        family: BrowserFamily::Chromium,
        path: "/usr/bin/microsoft-edge".into(),
    }
}

fn firefox() -> PageBrowser {
    PageBrowser {
        id: "firefox",
        name: "Firefox",
        family: BrowserFamily::Firefox,
        path: "/usr/bin/firefox".into(),
    }
}

fn ids(found: &[PageBrowser]) -> Vec<&'static str> {
    found.iter().map(|browser| browser.id).collect()
}

// describe: browsers of this computer

#[test]
fn finds_them_on_path_on_linux() {
    let found = installed_browsers(&Search::linux(&[
        ("/usr/bin/google-chrome", "\x7fELF"),
        ("/usr/bin/microsoft-edge", "\x7fELF"),
        ("/usr/bin/firefox", "\x7fELF"),
    ]));
    assert_eq!(found, [chrome(), edge(), firefox()]);
}

#[test]
fn leaves_out_a_snap_which_cannot_read_a_profile_kept_elsewhere() {
    let mut search = Search::linux(&[
        (
            "/usr/bin/firefox",
            "#!/bin/sh\nexec /snap/bin/firefox \"$@\"\n",
        ),
        ("/usr/bin/chromium", "\x7fELF"),
        (
            "/usr/bin/google-chrome",
            "#!/bin/bash\nexec -a \"$0\" \"$HERE/chrome\" \"$@\"\n",
        ),
    ]);
    search.real.insert("/usr/bin/chromium", "/usr/bin/snap");
    assert_eq!(ids(&installed_browsers(&search)), ["chrome"]);
    // A launcher that runs the snap by name is one too; a word that only contains it is not.
    assert!(runs_snap("#!/bin/sh\nexec snap run firefox"));
    assert!(!runs_snap("#!/bin/sh\nexec resnap runner"));
}

#[test]
fn looks_in_the_applications_folders_on_macos() {
    let search = Search {
        platform: SearchPlatform::Mac,
        env: HashMap::new(),
        files: HashMap::from([
            (
                "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                "",
            ),
            (
                "/home/me/Applications/Firefox.app/Contents/MacOS/firefox",
                "",
            ),
        ]),
        real: HashMap::new(),
    };
    assert_eq!(ids(&installed_browsers(&search)), ["edge", "firefox"]);
}

#[test]
fn looks_below_program_files_and_the_local_app_data_on_windows() {
    let search = Search {
        platform: SearchPlatform::Windows,
        env: HashMap::from([
            ("ProgramFiles", "C:\\Program Files"),
            ("ProgramFiles(x86)", "C:\\Program Files (x86)"),
            ("LOCALAPPDATA", "C:\\Users\\me\\AppData\\Local"),
        ]),
        files: HashMap::from([
            (
                "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
                "",
            ),
            (
                "C:\\Users\\me\\AppData\\Local\\Google\\Chrome\\Application\\chrome.exe",
                "",
            ),
        ]),
        real: HashMap::new(),
    };
    assert_eq!(ids(&installed_browsers(&search)), ["chrome", "edge"]);
}

#[test]
fn recognizes_the_default_browser_by_what_the_os_calls_it() {
    fn id(name: &str) -> Option<&'static str> {
        known_browser_named(Some(name)).map(|browser| browser.id)
    }
    assert_eq!(id("Google Chrome"), Some("chrome"));
    assert_eq!(id("google-chrome.desktop"), Some("chrome"));
    assert_eq!(id("Microsoft Edge"), Some("edge"));
    assert_eq!(id("microsoft-edge.desktop"), Some("edge"));
    assert_eq!(id("firefox_firefox.desktop"), Some("firefox"));
    assert_eq!(id("Brave Browser"), Some("brave"));
    assert_eq!(id("Safari"), None);
    assert_eq!(known_browser_named(None).map(|browser| browser.id), None);
    // What macOS and Windows say in place of Electron's application name.
    assert_eq!(id("com.google.chrome"), Some("chrome"));
    assert_eq!(id("com.microsoft.edgemac"), Some("edge"));
    assert_eq!(id("org.mozilla.firefox"), Some("firefox"));
    assert_eq!(id("com.apple.safari"), None);
    assert_eq!(id(&windows_prog_id_name("ChromeHTML")), Some("chrome"));
    assert_eq!(id(&windows_prog_id_name("MSEdgeHTM")), Some("edge"));
    assert_eq!(
        id(&windows_prog_id_name("FirefoxURL-308046B0AF4A39CB")),
        Some("firefox")
    );
    assert_eq!(id(&windows_prog_id_name("ChromiumHTM")), Some("chromium"));
    assert_eq!(id(&windows_prog_id_name("IE.HTTPS")), None);
}

#[test]
fn reads_the_default_browser_from_what_macos_and_windows_print() {
    let handlers = r#"(
        {
        LSHandlerPreferredVersions =         {
            LSHandlerRoleAll = "-";
        };
        LSHandlerRoleAll = "com.apple.mail";
        LSHandlerURLScheme = mailto;
    },
        {
        LSHandlerPreferredVersions =         {
            LSHandlerRoleAll = "-";
        };
        LSHandlerRoleAll = "com.google.chrome";
        LSHandlerURLScheme = https;
    }
)"#;
    assert_eq!(
        mac_https_handler(handlers).as_deref(),
        Some("com.google.chrome")
    );
    assert_eq!(mac_https_handler("(\n)"), None);
    let choice = "\r\nHKEY_CURRENT_USER\\Software\\...\\UserChoice\r\n    ProgId    REG_SZ    MSEdgeHTM\r\n\r\n";
    assert_eq!(windows_prog_id(choice).as_deref(), Some("MSEdgeHTM"));
    assert_eq!(
        windows_prog_id("ERROR: The system was unable to find the key."),
        None
    );
}

#[test]
fn opens_a_page_behind_a_gateway_in_the_default_browser_when_that_one_can_take_a_proxy() {
    let installed = [chrome(), edge(), firefox()];
    assert_eq!(
        gateway_browser(Some("Microsoft Edge"), &installed),
        Some(&edge())
    );
    assert_eq!(
        gateway_browser(Some("firefox.desktop"), &installed),
        Some(&firefox())
    );
    // Safari cannot; neither can a default that is not installed where Muxus can start it.
    assert_eq!(gateway_browser(Some("Safari"), &installed), Some(&chrome()));
    assert_eq!(
        gateway_browser(Some("Brave Browser"), &installed),
        Some(&chrome())
    );
    assert_eq!(gateway_browser(None, &[firefox()]), Some(&firefox()));
    assert_eq!(gateway_browser(Some("Google Chrome"), &[]), None);
}

// describe: starting a browser on a page

#[test]
fn gives_the_chromium_family_its_proxy_and_profile_on_the_command_line() {
    assert_eq!(
        browser_arguments(
            BrowserFamily::Chromium,
            "/profiles/p1",
            "https://ilo.lab/",
            Some("socks5://127.0.0.1:50123")
        ),
        [
            "--user-data-dir=/profiles/p1",
            "--proxy-server=socks5://127.0.0.1:50123",
            "--proxy-bypass-list=<-loopback>",
            "--no-first-run",
            "--no-default-browser-check",
            "https://ilo.lab/",
        ]
    );
    // Handing another address to the browser that is already open needs no proxy.
    assert_eq!(
        browser_arguments(
            BrowserFamily::Chromium,
            "/profiles/p1",
            "https://ilo.lab/x",
            None
        ),
        [
            "--user-data-dir=/profiles/p1",
            "--no-first-run",
            "--no-default-browser-check",
            "https://ilo.lab/x",
        ]
    );
}

#[test]
fn gives_firefox_its_profile_which_carries_the_proxy() {
    assert_eq!(
        browser_arguments(
            BrowserFamily::Firefox,
            "/profiles/p1",
            "https://ilo.lab/",
            Some("socks5://127.0.0.1:50123")
        ),
        ["--profile", "/profiles/p1", "https://ilo.lab/"]
    );
    let prefs = firefox_proxy_prefs("socks5://127.0.0.1:50123");
    assert!(prefs.contains("user_pref(\"network.proxy.type\", 1);\n"));
    assert!(prefs.contains("user_pref(\"network.proxy.socks\", \"127.0.0.1\");\n"));
    assert!(prefs.contains("user_pref(\"network.proxy.socks_port\", 50123);\n"));
    assert!(prefs.contains("user_pref(\"network.proxy.socks_remote_dns\", true);\n"));
    assert!(prefs.contains("user_pref(\"network.proxy.allow_hijacking_localhost\", true);\n"));
    assert!(prefs.contains("user_pref(\"network.proxy.no_proxies_on\", \"\");\n"));
}

// describe: the browsers Muxus started

/// A browser that runs until the test ends it.
struct Fake {
    ended: Receiver<Option<String>>,
    killed: Arc<Mutex<bool>>,
}

impl BrowserProcess for Fake {
    fn wait(&mut self) -> Option<String> {
        self.ended.recv().unwrap_or(None)
    }
    fn stopper(&self) -> Box<dyn Fn() + Send + Sync> {
        let killed = self.killed.clone();
        Box::new(move || *killed.lock().unwrap() = true)
    }
}

struct Started {
    file: String,
    args: Vec<String>,
    /// Sending ends the browser, with the error it could not be run with.
    end: Sender<Option<String>>,
    killed: Arc<Mutex<bool>>,
}

struct Harness {
    root: tempfile::TempDir,
    stopped: Arc<Mutex<Vec<String>>>,
    started: Arc<Mutex<Vec<Started>>>,
}

impl Harness {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().unwrap(),
            stopped: Arc::default(),
            started: Arc::default(),
        }
    }

    fn browsers(
        &self,
        installed: Vec<PageBrowser>,
        default_name: Option<&'static str>,
    ) -> PageBrowsers {
        let (stopped, started) = (self.stopped.clone(), self.started.clone());
        PageBrowsers::new(PageBrowserOptions {
            profile_root: self.root.path().to_owned(),
            stop_forward: Box::new(move |id| stopped.lock().unwrap().push(id.to_owned())),
            installed: Box::new(move || installed.clone()),
            default_browser_name: Box::new(move || default_name.map(str::to_owned)),
            environment: Box::new(|| None),
            start: Box::new(move |file, args, _| {
                let (end, ended) = channel();
                let killed = Arc::new(Mutex::new(false));
                started.lock().unwrap().push(Started {
                    file: file.to_owned(),
                    args: args.to_vec(),
                    end,
                    killed: killed.clone(),
                });
                Ok(Box::new(Fake { ended, killed }))
            }),
            settle: Duration::from_millis(60),
        })
    }

    fn stopped(&self) -> Vec<String> {
        self.stopped.lock().unwrap().clone()
    }

    fn profile(&self, browser: &str) -> String {
        self.root
            .path()
            .join(browser)
            .join("p1")
            .to_string_lossy()
            .into_owned()
    }

    /// The watcher of a browser that ended works on a thread of its own.
    fn until(&self, what: impl Fn() -> bool) {
        for _ in 0..400 {
            if what() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("it never happened");
    }
}

fn request() -> ProxiedPage {
    ProxiedPage {
        key: "p1".into(),
        url: "https://ilo.lab/".into(),
        proxy: "socks5://127.0.0.1:50123".into(),
        forward_id: Some("f1".into()),
    }
}

fn opened(browser: &str) -> WebPageBrowserResult {
    WebPageBrowserResult::Opened {
        browser: Some(browser.into()),
    }
}

fn reason(result: &WebPageBrowserResult) -> Option<WebPageBrowserFailure> {
    match result {
        WebPageBrowserResult::Refused { reason, .. } => Some(*reason),
        WebPageBrowserResult::Opened { .. } => None,
    }
}

#[test]
fn starts_the_default_browser_with_a_profile_kept_for_the_page() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![chrome(), edge()], Some("microsoft-edge.desktop"));
    assert_eq!(pages.open(&request()), opened("Edge"));
    let started = harness.started.lock().unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].file, edge().path);
    assert_eq!(
        started[0].args[0],
        format!("--user-data-dir={}", harness.profile("edge"))
    );
    assert!(pages.is_running("p1"));
    assert!(harness.stopped().is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(harness.profile("edge"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}

#[test]
fn stops_the_route_when_the_browser_closes() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![chrome()], None);
    pages.open(&request());
    harness.started.lock().unwrap()[0].end.send(None).unwrap();
    harness.until(|| !pages.is_running("p1"));
    harness.until(|| harness.stopped() == ["f1"]);
}

#[test]
fn writes_the_proxy_into_a_firefox_profile_before_starting_it() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![firefox()], None);
    assert_eq!(pages.open(&request()), opened("Firefox"));
    let profile = harness.profile("firefox");
    assert_eq!(
        harness.started.lock().unwrap()[0].args,
        ["--profile", profile.as_str(), "https://ilo.lab/"]
    );
    let prefs = std::fs::read_to_string(std::path::Path::new(&profile).join("user.js")).unwrap();
    assert!(prefs.contains("\"network.proxy.socks_port\", 50123"));
}

#[test]
fn hands_another_address_to_the_browser_that_is_already_open_and_drops_the_spare_route() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![chrome()], None);
    pages.open(&request());
    let again = ProxiedPage {
        url: "https://ilo.lab/x".into(),
        forward_id: Some("f2".into()),
        ..request()
    };
    assert_eq!(pages.open(&again), opened("Chrome"));
    {
        let started = harness.started.lock().unwrap();
        assert_eq!(started.len(), 2);
        assert!(
            !started[1]
                .args
                .contains(&"--proxy-server=socks5://127.0.0.1:50123".to_owned())
        );
        assert_eq!(
            started[1].args.last().map(String::as_str),
            Some("https://ilo.lab/x")
        );
    }
    assert_eq!(harness.stopped(), ["f2"]);
    assert_eq!(pages.reuse("p1", "https://ilo.lab/y"), opened("Chrome"));
    assert_eq!(
        reason(&pages.reuse("other", "https://ilo.lab/")),
        Some(WebPageBrowserFailure::NotRunning)
    );
}

#[test]
fn says_so_when_no_browser_can_take_a_proxy_and_stops_the_route() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![], Some("Safari"));
    assert_eq!(
        reason(&pages.open(&request())),
        Some(WebPageBrowserFailure::NoBrowser)
    );
    assert_eq!(harness.stopped(), ["f1"]);
    assert!(harness.started.lock().unwrap().is_empty());
}

#[test]
fn reports_a_browser_that_closes_right_away_and_stops_the_route() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![chrome()], None);
    let opening = {
        let pages = pages.clone();
        std::thread::spawn(move || pages.open(&request()))
    };
    harness.until(|| !harness.started.lock().unwrap().is_empty());
    harness.started.lock().unwrap()[0].end.send(None).unwrap();
    let result = opening.join().unwrap();
    assert_eq!(reason(&result), Some(WebPageBrowserFailure::Failed));
    assert!(matches!(
        &result,
        WebPageBrowserResult::Refused { message, .. } if message.starts_with("Chrome closed right away.")
    ));
    assert!(!pages.is_running("p1"));
    assert_eq!(harness.stopped(), ["f1"]);
}

#[test]
fn closes_what_it_started_when_muxus_quits() {
    let harness = Harness::new();
    let pages = harness.browsers(vec![chrome()], None);
    pages.open(&request());
    pages.close_all();
    assert!(*harness.started.lock().unwrap()[0].killed.lock().unwrap());
    assert_eq!(harness.stopped(), ["f1"]);
    assert!(!pages.is_running("p1"));
}

// What `muxus:web:open-browser` checks before it starts anything (electron/src/link-ipc.ts).

#[test]
fn reads_a_request_to_open_a_page_in_a_browser() {
    assert_eq!(
        parse_browser_request(&json!({ "key": "p1", "url": "https://ilo.lab/" })),
        Ok(BrowserHandOff::Default {
            url: "https://ilo.lab/".into()
        })
    );
    assert_eq!(
        parse_browser_request(&json!({
            "key": "p1", "url": "https://ilo.lab/", "proxy": "socks5://127.0.0.1:50123", "forwardId": "f1",
        })),
        Ok(BrowserHandOff::Proxied(request()))
    );
    assert_eq!(
        parse_browser_request(&json!({ "key": "p1", "url": "https://ilo.lab/x", "reuse": true })),
        Ok(BrowserHandOff::Reuse {
            key: "p1".into(),
            url: "https://ilo.lab/x".into()
        })
    );
    // A refused request still names its forward, which nothing will use now.
    assert_eq!(
        parse_browser_request(
            &json!({ "key": "a b", "url": "https://ilo.lab/", "forwardId": "f1" })
        ),
        Err(Some("f1".into()))
    );
    assert_eq!(
        parse_browser_request(&json!({ "key": "p1", "url": "file:///etc/passwd" })),
        Err(None)
    );
    assert_eq!(
        parse_browser_request(
            &json!({ "key": "p1", "url": "https://ilo.lab/", "proxy": "socks5://10.0.0.1:1" })
        ),
        Err(None)
    );
    assert_eq!(
        parse_browser_request(
            &json!({ "key": "p1", "url": format!("https://x/{}", "a".repeat(4096)) })
        ),
        Err(None)
    );
    assert_eq!(
        reason(&refused_browser_request()),
        Some(WebPageBrowserFailure::Invalid)
    );
}
