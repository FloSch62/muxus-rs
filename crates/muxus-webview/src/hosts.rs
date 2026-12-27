//! The app's side of the pages on screen: one process for each page that is open, which
//! shows that page's views (see [`crate::protocol`]). A page's views share its cookies, its
//! storage and its route, as the tabs of one Electron session partition do.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::pages::is_page_key;
use crate::protocol::{
    PageCommand, PageEvent, PageHostLaunch, WEB_WINDOW_ARG, WebWindowLaunch, line,
};
use crate::request::is_proxy;

/// What the pages tell the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageHostEvent {
    /// Something happened in a page.
    Page { key: String, event: PageEvent },
    /// A page's process ended by itself, and its views with it; with `error` when it could
    /// not show pages or stopped working. A page the app closed is not told.
    Exited { key: String, error: Option<String> },
}

struct Host {
    /// Tells this process apart from a later one for the same page.
    serial: u64,
    stdin: ChildStdin,
    /// The route the process was last given.
    proxy: Option<String>,
}

/// What giving a page its route came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRouted {
    /// A process was started for the page: it shows no view yet.
    Started,
    /// The page's views go on through the route.
    Kept,
}

struct Inner {
    program: PathBuf,
    args: Vec<OsString>,
    /// What a process is started with beside the app's own environment.
    env: Vec<(OsString, OsString)>,
    data_root: PathBuf,
    /// Whether a process can be given another route while it shows views. WebKitGTK can;
    /// WebView2 and WKWebView take their proxy when the first view is made, so there the
    /// page is started again.
    reroutes: bool,
    hosts: Mutex<HashMap<String, Host>>,
    shortcuts: Mutex<Vec<String>>,
    next_serial: AtomicU64,
    next_view: AtomicU64,
    events_tx: async_channel::Sender<PageHostEvent>,
    events_rx: async_channel::Receiver<PageHostEvent>,
}

/// Every page process of the app, by the page's key.
#[derive(Clone)]
pub struct PageHosts {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Write one command; false when the process is gone.
fn send(host: &mut Host, command: &PageCommand) -> bool {
    let text = line(command);
    host.stdin.write_all(text.as_bytes()).is_ok() && host.stdin.flush().is_ok()
}

/// A folder only this user can read: it holds the page's cookies.
fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

impl PageHosts {
    /// Pages shown by this very program (`muxus --web-window`), each keeping its cookies and
    /// storage in a folder of its own under `data_root`.
    pub fn for_current_exe(data_root: impl Into<PathBuf>) -> std::io::Result<Self> {
        Ok(Self::with_command(
            std::env::current_exe()?,
            vec![WEB_WINDOW_ARG.into()],
            data_root,
        ))
    }

    /// Pages shown by `program args…` (tests use a script that speaks the protocol).
    pub fn with_command(
        program: impl Into<PathBuf>,
        args: Vec<OsString>,
        data_root: impl Into<PathBuf>,
    ) -> Self {
        let (events_tx, events_rx) = async_channel::unbounded();
        Self {
            inner: Arc::new(Inner {
                program: program.into(),
                args,
                env: Vec::new(),
                data_root: data_root.into(),
                reroutes: cfg!(target_os = "linux"),
                hosts: Mutex::new(HashMap::new()),
                shortcuts: Mutex::new(Vec::new()),
                next_serial: AtomicU64::new(1),
                next_view: AtomicU64::new(1),
                events_tx,
                events_rx,
            }),
        }
    }

    /// The same, with variables set for every process on top of the app's environment. Only
    /// before the first page opens.
    pub fn with_env(mut self, env: Vec<(OsString, OsString)>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.env = env;
        }
        self
    }

    /// What the pages tell, in the order it happened.
    pub fn events(&self) -> async_channel::Receiver<PageHostEvent> {
        self.inner.events_rx.clone()
    }

    /// A number for a new view, which no other view of the app has.
    pub fn next_view_id(&self) -> u64 {
        self.inner.next_view.fetch_add(1, Ordering::Relaxed)
    }

    /// Where a page keeps its cookies and storage.
    pub fn data_directory(&self, key: &str) -> PathBuf {
        self.inner.data_root.join(key)
    }

    /// Whether a page's process runs.
    pub fn is_running(&self, key: &str) -> bool {
        lock(&self.inner.hosts).contains_key(key)
    }

    /// The chords of the app's own commands, which every page leaves to the app.
    pub fn set_shortcuts(&self, chords: Vec<String>) {
        let mut shortcuts = lock(&self.inner.shortcuts);
        if *shortcuts == chords {
            return;
        }
        *shortcuts = chords.clone();
        drop(shortcuts);
        let command = PageCommand::Shortcuts { chords };
        for host in lock(&self.inner.hosts).values_mut() {
            send(host, &command);
        }
    }

    /// Give a page its route, starting its process when it has none: every view of the page
    /// goes on through `proxy`, or straight from this computer without one. Where a process
    /// cannot change its route, another route starts the page again, without its views.
    pub fn set_route(&self, key: &str, proxy: Option<&str>) -> Result<PageRouted, String> {
        if !is_page_key(key) || proxy.is_some_and(|proxy| !is_proxy(proxy)) {
            return Err("The page cannot be shown: its session has no valid name or route.".into());
        }
        let mut hosts = lock(&self.inner.hosts);
        if let Some(host) = hosts.get_mut(key) {
            if host.proxy.as_deref() == proxy {
                return Ok(PageRouted::Kept);
            }
            let routed = self.inner.reroutes
                && send(
                    host,
                    &PageCommand::Route {
                        proxy: proxy.map(str::to_owned),
                    },
                );
            if routed {
                host.proxy = proxy.map(str::to_owned);
                return Ok(PageRouted::Kept);
            }
            // The one that runs is told to go; what it still says is not this page's any more.
            if let Some(mut old) = hosts.remove(key) {
                send(&mut old, &PageCommand::Close);
            }
        }
        let data_directory = self.data_directory(key);
        create_private_dir(&data_directory).map_err(|error| {
            format!(
                "Could not create {} for the page: {error}",
                data_directory.display()
            )
        })?;
        let launch = WebWindowLaunch {
            pages: Some(PageHostLaunch {
                key: key.to_owned(),
                data_directory,
                proxy: proxy.map(str::to_owned),
                shortcuts: lock(&self.inner.shortcuts).clone(),
            }),
            topology: None,
        };
        self.spawn(hosts, key.to_owned(), &launch)?;
        Ok(PageRouted::Started)
    }

    /// Ask something of a page's process; false when the page has none.
    pub fn send(&self, key: &str, command: PageCommand) -> bool {
        lock(&self.inner.hosts)
            .get_mut(key)
            .is_some_and(|host| send(host, &command))
    }

    /// End a page's process, as its session ends.
    pub fn close(&self, key: &str) {
        if let Some(mut host) = lock(&self.inner.hosts).remove(key) {
            // A process whose stdin ends closes too, should it miss the command.
            send(&mut host, &PageCommand::Close);
        }
    }

    /// End every page's process, as the last app window closes.
    pub fn close_all(&self) {
        let mut hosts = lock(&self.inner.hosts);
        for host in hosts.values_mut() {
            send(host, &PageCommand::Close);
        }
        hosts.clear();
    }

    /// Start the process, hand it its launch line and watch it until it exits.
    fn spawn(
        &self,
        mut hosts: MutexGuard<'_, HashMap<String, Host>>,
        key: String,
        launch: &WebWindowLaunch,
    ) -> Result<(), String> {
        let mut child = Command::new(&self.inner.program)
            .args(&self.inner.args)
            .envs(self.inner.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| format!("Could not start the page: {error}"))?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Could not start the page.".into());
        };
        if let Err(error) = stdin
            .write_all(line(launch).as_bytes())
            .and_then(|()| stdin.flush())
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("Could not start the page: {error}"));
        }
        let serial = self.inner.next_serial.fetch_add(1, Ordering::Relaxed);
        let proxy = launch.pages.as_ref().and_then(|page| page.proxy.clone());
        hosts.insert(
            key.clone(),
            Host {
                serial,
                stdin,
                proxy,
            },
        );
        drop(hosts);

        let inner = Arc::downgrade(&self.inner);
        let events = self.inner.events_tx.clone();
        // Whether this process is still the page's: one that was closed or replaced is not.
        let current = move |inner: &std::sync::Weak<Inner>, key: &str| {
            inner.upgrade().is_some_and(|inner| {
                lock(&inner.hosts)
                    .get(key)
                    .is_some_and(|host| host.serial == serial)
            })
        };
        let watch = move || {
            let mut error = None;
            for text in BufReader::new(stdout).lines() {
                let Ok(text) = text else { break };
                match serde_json::from_str::<PageEvent>(&text) {
                    Ok(PageEvent::Error { message }) => error = Some(message),
                    Ok(event) => {
                        if current(&inner, &key) {
                            let _ = events.try_send(PageHostEvent::Page {
                                key: key.clone(),
                                event,
                            });
                        }
                    }
                    Err(_) => {}
                }
            }
            let status = child.wait();
            if error.is_none() {
                error = match status {
                    Ok(status) if status.success() => None,
                    Ok(status) => Some(format!("The page stopped working ({status}).")),
                    Err(err) => Some(format!("The page stopped working: {err}")),
                };
            }
            // A page the app closed, or started again, is not told to have ended.
            let Some(inner) = inner.upgrade() else { return };
            let mut hosts = lock(&inner.hosts);
            if hosts.get(&key).is_some_and(|host| host.serial == serial) {
                hosts.remove(&key);
                drop(hosts);
                let _ = events.try_send(PageHostEvent::Exited { key, error });
            }
        };
        std::thread::Builder::new()
            .name("web-page".into())
            .spawn(watch)
            .map(|_| ())
            // Without a watcher nobody would hear the page; it runs on, so say so.
            .map_err(|error| format!("Could not watch the page: {error}"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A stand-in page process: says it is ready, logs what it is told, answers an `open`
    /// with the view's state, and exits on `close`.
    const PAGE: &str = r#"
read -r launch
printf '%s\n' "$launch" > "$0.launch"
echo '{"event":"ready"}'
while read -r cmd; do
  printf '%s\n' "$cmd" >> "$0.commands"
  case "$cmd" in
    *'"op":"open"'*) echo '{"event":"opened","view":1,"embedded":false}'
      echo '{"event":"state","view":1,"url":"https://ilo.lab/","title":"iLO","loading":false,"canGoBack":false,"canGoForward":false}' ;;
    *'"op":"close"'*) exit 0 ;;
  esac
done
"#;

    fn hosts(script: &str, scratch: &Path) -> (PageHosts, PathBuf) {
        let log = scratch.join("page");
        let hosts = PageHosts::with_command(
            "/bin/sh",
            vec!["-c".into(), script.into(), log.clone().into()],
            scratch.join("web-pages"),
        );
        (hosts, log)
    }

    fn next(hosts: &PageHosts) -> PageHostEvent {
        let events = hosts.events();
        for _ in 0..400 {
            if let Ok(event) = events.try_recv() {
                return event;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the page told nothing");
    }

    fn wait_for(path: &Path, text: &str) -> String {
        for _ in 0..400 {
            let content = std::fs::read_to_string(path).unwrap_or_default();
            if content.contains(text) {
                return content;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{} never had {text}", path.display());
    }

    fn page(event: PageEvent) -> PageHostEvent {
        PageHostEvent::Page {
            key: "host_1".into(),
            event,
        }
    }

    #[test]
    fn starts_one_process_for_a_page_and_talks_to_it() {
        let scratch = tempfile::tempdir().unwrap();
        let (hosts, log) = hosts(PAGE, scratch.path());
        hosts.set_shortcuts(vec!["CS:KeyT".into()]);
        assert_eq!(
            hosts.set_route("host_1", Some("socks5://127.0.0.1:41000")),
            Ok(PageRouted::Started)
        );
        assert!(hosts.is_running("host_1"));
        let launch: WebWindowLaunch =
            serde_json::from_str(wait_for(&log.with_extension("launch"), "dataDirectory").trim())
                .unwrap();
        assert_eq!(
            launch.pages,
            Some(PageHostLaunch {
                key: "host_1".into(),
                data_directory: scratch.path().join("web-pages/host_1"),
                proxy: Some("socks5://127.0.0.1:41000".into()),
                shortcuts: vec!["CS:KeyT".into()],
            })
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(scratch.path().join("web-pages/host_1"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        assert_eq!(next(&hosts), page(PageEvent::Ready));

        let view = hosts.next_view_id();
        assert_ne!(view, hosts.next_view_id());
        assert!(hosts.send(
            "host_1",
            PageCommand::Open {
                view,
                url: "https://ilo.lab/".into(),
                title: "Rack 4 iLO".into(),
                parent: None,
                bounds: None,
                visible: true,
            }
        ));
        assert_eq!(
            next(&hosts),
            page(PageEvent::Opened {
                view: 1,
                embedded: false
            })
        );
        assert!(
            matches!(next(&hosts), PageHostEvent::Page { event: PageEvent::State { title, .. }, .. } if title == "iLO")
        );

        // A route found again goes to the process that runs; so do new chords.
        assert_eq!(hosts.set_route("host_1", None), Ok(PageRouted::Kept));
        hosts.set_shortcuts(vec!["C:PageDown".into()]);
        let commands = wait_for(&log.with_extension("commands"), "shortcuts");
        assert!(commands.contains(r#"{"op":"route"}"#), "{commands}");
        assert!(
            commands.contains(r#"{"op":"shortcuts","chords":["C:PageDown"]}"#),
            "{commands}"
        );
        assert!(!hosts.send("other", PageCommand::Back { view: 1 }));

        // The page says when its process ends by itself.
        assert!(hosts.send("host_1", PageCommand::Close));
        assert_eq!(
            next(&hosts),
            PageHostEvent::Exited {
                key: "host_1".into(),
                error: None
            }
        );
        assert!(!hosts.is_running("host_1"));
    }

    #[test]
    fn starts_a_page_again_where_a_route_cannot_change_while_it_is_open() {
        let scratch = tempfile::tempdir().unwrap();
        let (mut hosts, log) = hosts(PAGE, scratch.path());
        Arc::get_mut(&mut hosts.inner).unwrap().reroutes = false;
        assert_eq!(hosts.set_route("host_1", None), Ok(PageRouted::Started));
        assert_eq!(next(&hosts), page(PageEvent::Ready));
        // The same route again leaves the page alone.
        assert_eq!(hosts.set_route("host_1", None), Ok(PageRouted::Kept));
        std::fs::remove_file(log.with_extension("launch")).unwrap();
        assert_eq!(
            hosts.set_route("host_1", Some("socks5://127.0.0.1:41001")),
            Ok(PageRouted::Started)
        );
        // The first process was told to go, and only the second one is heard.
        assert_eq!(next(&hosts), page(PageEvent::Ready));
        assert!(wait_for(&log.with_extension("commands"), "close").contains(r#"{"op":"close"}"#));
        assert!(wait_for(&log.with_extension("launch"), "41001").contains("127.0.0.1:41001"));
        assert!(hosts.is_running("host_1"));
        std::thread::sleep(Duration::from_millis(150));
        assert!(hosts.events().try_recv().is_err());
    }

    #[test]
    fn refuses_a_session_that_could_leave_its_place() {
        let scratch = tempfile::tempdir().unwrap();
        let (hosts, _) = hosts(PAGE, scratch.path());
        assert!(hosts.set_route("../x", None).is_err());
        assert!(
            hosts
                .set_route("host_1", Some("socks5://10.0.0.1:1080"))
                .is_err()
        );
        assert!(!scratch.path().join("web-pages").exists());
    }

    #[test]
    fn says_why_a_page_could_not_be_shown_or_that_it_stopped() {
        let scratch = tempfile::tempdir().unwrap();
        let script = r#"read launch; echo '{"event":"error","message":"no display"}'; exit 1"#;
        let (hosts, _) = hosts(script, scratch.path());
        assert_eq!(hosts.set_route("host_1", None), Ok(PageRouted::Started));
        assert_eq!(
            next(&hosts),
            PageHostEvent::Exited {
                key: "host_1".into(),
                error: Some("no display".into())
            }
        );
        let (hosts, _) = super::tests::hosts("read launch; exit 3", scratch.path());
        assert_eq!(hosts.set_route("host_1", None), Ok(PageRouted::Started));
        assert!(matches!(
            next(&hosts),
            PageHostEvent::Exited { error: Some(error), .. } if error.starts_with("The page stopped working")
        ));
        // The next route starts the page again.
        assert!(!hosts.is_running("host_1"));
    }

    #[test]
    fn closes_pages_without_a_word_of_it() {
        let scratch = tempfile::tempdir().unwrap();
        let (hosts, log) = hosts(PAGE, scratch.path());
        hosts.set_route("a", None).unwrap();
        hosts.set_route("b", None).unwrap();
        assert!(matches!(next(&hosts), PageHostEvent::Page { .. }));
        assert!(matches!(next(&hosts), PageHostEvent::Page { .. }));
        hosts.close("a");
        assert!(!hosts.is_running("a"));
        assert!(hosts.is_running("b"));
        hosts.close_all();
        assert!(!hosts.is_running("b"));
        for _ in 0..400 {
            let commands =
                std::fs::read_to_string(log.with_extension("commands")).unwrap_or_default();
            if commands.matches(r#"{"op":"close"}"#).count() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(150));
        assert!(hosts.events().try_recv().is_err());
    }
}
