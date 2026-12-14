//! One Muxus per data folder (`app.requestSingleInstanceLock` and the `second-instance` event
//! in `electron/src/main.ts`).
//!
//! The first process takes an exclusive lock on a per-user lock file and listens on a
//! per-user Unix socket (a named pipe on Windows). A later launch finds the lock taken, hands
//! its command line to the running instance and exits; the running instance turns it into a
//! [`DesktopEvent`]. The launch is parsed by the process that was started (structured data,
//! as Electron forwards it, because argument order may differ in a re-parse), and validated
//! again by the receiver ([`launch_from_payload`]), since anything on the socket is untrusted.
//!
//! The lock is keyed by the data folder, so a sandboxed run (`MUXUS_DATA_DIR`) or a
//! development build never hands its launch to the installed app.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use muxus_core::api::CommandLineLaunch;
use muxus_import::launch::{parse_command_line_launch, parse_command_line_launch_data};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;

use super::events::{DesktopEvent, DesktopEventSender, DesktopEvents, desktop_events};

/// What a later launch sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstancePayload {
    /// Its full command line, executable first.
    pub argv: Vec<String>,
    /// The launch it parsed itself.
    pub launch: Option<CommandLineLaunch>,
}

/// The largest message a later launch may send.
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024;
/// How long a later launch keeps trying to reach a running instance that is still starting.
const CONNECT_PATIENCE: Duration = Duration::from_secs(5);
/// How long a relaunched update waits for the old process to exit.
const RELAUNCH_PATIENCE: Duration = Duration::from_secs(60);
const REPLY: &str = "ok";

/// The launch a payload asks for: the structured launch when it validates, else the command
/// line parsed again. `None` means "just show the window".
pub fn launch_from_payload(payload: &InstancePayload) -> Option<CommandLineLaunch> {
    payload
        .launch
        .as_ref()
        .and_then(|launch| serde_json::to_value(launch).ok())
        .and_then(|value| parse_command_line_launch_data(&value))
        .or_else(|| parse_command_line_launch(&payload.argv))
}

/// The event a payload turns into.
pub fn event_for_payload(payload: &InstancePayload) -> DesktopEvent {
    match launch_from_payload(payload) {
        Some(launch) => DesktopEvent::Launch(launch),
        None => DesktopEvent::Focus,
    }
}

/// The length of a socket's file name: `muxus-rs-<16 hex digits>.sock`.
#[cfg(unix)]
const SOCKET_FILE_LEN: usize = "muxus-rs-".len() + 16 + ".sock".len();

/// Lock and socket names for one data folder: `muxus-rs-<hash>`.
pub fn instance_name(data_dir: &Path) -> String {
    let canonical = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let digest = sha2::Sha256::digest(canonical.to_string_lossy().as_bytes());
    let hex: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("muxus-rs-{hex}")
}

/// The longest path a Unix socket can be bound at: `sockaddr_un.sun_path` holds 104 bytes on
/// macOS and the BSDs (108 on Linux), the terminating NUL included.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 103;

/// Where the lock and the socket go when the usual folder is too deep for a socket path.
#[cfg(unix)]
const SHORT_RUNTIME_BASE: &str = "/tmp";

/// Whether the instance socket of every data folder fits under `dir`.
#[cfg(unix)]
fn socket_fits(dir: &Path) -> bool {
    dir.as_os_str().len() + 1 + SOCKET_FILE_LEN <= MAX_SOCKET_PATH
}

/// `preferred`, or `short` when a socket path under `preferred` would be too long to bind
/// (a long `$TMPDIR`), so the lock is never given up for want of a socket.
#[cfg(unix)]
fn runtime_dir_within(preferred: PathBuf, short: PathBuf) -> PathBuf {
    if socket_fits(&preferred) {
        preferred
    } else {
        short
    }
}

/// The per-user folder for the lock and the socket: `$XDG_RUNTIME_DIR`, else a private
/// folder in the temporary directory, else (when either is too deep for a socket) a private
/// folder in `/tmp`.
pub fn runtime_dir() -> PathBuf {
    #[cfg(unix)]
    {
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let folder = format!("muxus-rs-{uid}");
        let preferred = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute() && dir.is_dir())
            .unwrap_or_else(|| std::env::temp_dir().join(&folder));
        runtime_dir_within(preferred, Path::new(SHORT_RUNTIME_BASE).join(folder))
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("muxus-rs")
    }
}

/// How [`acquire`] ended.
pub enum Acquired {
    /// This is the running instance: keep the guard alive for the whole run and subscribe to
    /// [`PrimaryInstance::events`].
    Primary(PrimaryInstance),
    /// Another instance runs; the launch was handed to it (`true`) or could not be delivered
    /// (`false`, the other instance is still starting or hung). Either way, exit.
    Secondary { delivered: bool },
}

/// The running instance: holds the lock and listens for later launches.
pub struct PrimaryInstance {
    _lock: File,
    events: DesktopEvents,
    sender: DesktopEventSender,
    #[cfg(unix)]
    socket: PathBuf,
}

impl PrimaryInstance {
    /// Later launches, focus requests and (through [`PrimaryInstance::sender`]) anything else
    /// the desktop shell reports.
    pub fn events(&self) -> DesktopEvents {
        self.events.clone()
    }

    /// For other sources of the same events (macOS `open-url`, tests).
    pub fn sender(&self) -> DesktopEventSender {
        self.sender.clone()
    }
}

#[cfg(unix)]
impl Drop for PrimaryInstance {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Wait for a process this one replaces (an update relaunch) to exit.
pub fn wait_for_exit(pid: u32, patience: Duration) {
    let deadline = Instant::now() + patience;
    while process_alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn process_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return false;
        };
        // SAFETY: signal 0 only checks that the process exists.
        let result = unsafe { libc::kill(pid, 0) };
        result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// Chromium's process singleton in the data folder: a symlink to `<host>-<pid>`.
const ELECTRON_SINGLETON_LOCK: &str = "SingletonLock";

/// The process id of an Electron Muxus that runs on `data_dir`, if one does. Both apps would
/// otherwise write the same database and client state at once. Read as Chromium reads its own
/// lock: a live process on this host holds it; a lock left by a crash or by another host does
/// not.
pub fn electron_instance(data_dir: &Path) -> Option<u32> {
    let target = std::fs::read_link(data_dir.join(ELECTRON_SINGLETON_LOCK)).ok()?;
    let target = target.to_string_lossy();
    let (host, pid) = parse_singleton_lock(&target)?;
    (Some(host) == host_name().as_deref() && pid != std::process::id() && process_alive(pid))
        .then_some(pid)
}

fn parse_singleton_lock(target: &str) -> Option<(&str, u32)> {
    let (host, pid) = target.rsplit_once('-')?;
    Some((host, pid.parse().ok()?))
}

fn host_name() -> Option<String> {
    #[cfg(unix)]
    {
        let mut buffer = [0u8; 256];
        // SAFETY: the buffer is writable for its whole length.
        let result = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
        if result != 0 {
            return None;
        }
        let end = buffer.iter().position(|&byte| byte == 0)?;
        String::from_utf8(buffer[..end].to_vec()).ok()
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Become the running instance for `data_dir`, or hand `argv` to the one that is.
pub fn acquire(data_dir: &Path, argv: &[String]) -> std::io::Result<Acquired> {
    acquire_in(&runtime_dir(), data_dir, argv)
}

/// [`acquire`] with an explicit folder for the lock and the socket (tests).
pub fn acquire_in(runtime: &Path, data_dir: &Path, argv: &[String]) -> std::io::Result<Acquired> {
    if let Some(pid) = std::env::var(muxus_session::updater::RELAUNCH_AFTER_PID_VAR)
        .ok()
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|pid| *pid != std::process::id())
    {
        wait_for_exit(pid, RELAUNCH_PATIENCE);
    }
    create_private_dir(runtime)?;
    let name = instance_name(data_dir);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(runtime.join(format!("{name}.lock")))?;
    let payload = InstancePayload {
        argv: argv.to_vec(),
        launch: parse_command_line_launch(argv),
    };
    // The lock is checked again between attempts to reach its holder: a process spawned
    // while the holder ran shares its open lock until that process execs, so the lock can
    // outlast an instance that has just quit by as long as such a spawn takes.
    let deadline = Instant::now() + CONNECT_PATIENCE;
    loop {
        match lock.try_lock() {
            Ok(()) => return listen(runtime, &name, lock),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
        if let Some(delivered) = hand_over(runtime, &name, &payload) {
            return Ok(Acquired::Secondary { delivered });
        }
        if Instant::now() >= deadline {
            return Ok(Acquired::Secondary { delivered: false });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // A shared base such as /tmp lets anyone plant a link where the folder should be.
        let meta = std::fs::symlink_metadata(dir)?;
        if meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{} is a symbolic link", dir.display()),
            ));
        }
        // SAFETY: getuid has no preconditions.
        if meta.uid() != unsafe { libc::getuid() } {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{} belongs to another user", dir.display()),
            ));
        }
        let shared_base =
            dir.starts_with(std::env::temp_dir()) || dir.starts_with(SHORT_RUNTIME_BASE);
        if meta.mode() & 0o077 != 0 && shared_base {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Read one payload line and answer it.
#[cfg(unix)]
fn serve_connection<S: Read + Write>(stream: S, sender: &DesktopEventSender) {
    let mut reader = BufReader::new(stream.take(MAX_PAYLOAD_BYTES));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let Ok(payload) = serde_json::from_str::<InstancePayload>(line.trim_end()) else {
        return;
    };
    sender.send(event_for_payload(&payload));
    let mut stream = reader.into_inner().into_inner();
    let _ = stream.write_all(format!("{REPLY}\n").as_bytes());
    let _ = stream.flush();
}

#[cfg(unix)]
fn listen(runtime: &Path, name: &str, lock: File) -> std::io::Result<Acquired> {
    use std::os::unix::net::UnixListener;
    let socket = runtime.join(format!("{name}.sock"));
    // A socket left by a crashed instance; the lock says nobody serves it.
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    }
    let (sender, events) = desktop_events();
    let serving = sender.clone();
    std::thread::Builder::new()
        .name("muxus-instance".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                serve_connection(stream, &serving);
                if serving.is_closed() {
                    break;
                }
            }
        })?;
    Ok(Acquired::Primary(PrimaryInstance {
        _lock: lock,
        events,
        sender,
        socket,
    }))
}

/// Send `payload` to the running instance: whether it answered, or `None` when it could not
/// be reached (still starting, or gone).
#[cfg(unix)]
fn hand_over(runtime: &Path, name: &str, payload: &InstancePayload) -> Option<bool> {
    use std::os::unix::net::UnixStream;
    let stream = UnixStream::connect(runtime.join(format!("{name}.sock"))).ok()?;
    let _ = stream.set_read_timeout(Some(CONNECT_PATIENCE));
    Some(send_payload(stream, payload))
}

fn send_payload(mut stream: impl Read + Write, payload: &InstancePayload) -> bool {
    let Ok(mut line) = serde_json::to_string(payload) else {
        return false;
    };
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).is_ok() && reply.trim() == REPLY
}

#[cfg(windows)]
fn pipe_name(name: &str) -> String {
    let user = std::env::var("USERNAME").unwrap_or_default();
    let user: String = user
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .collect();
    format!(r"\\.\pipe\{name}-{user}")
}

#[cfg(windows)]
fn listen(_runtime: &Path, name: &str, lock: File) -> std::io::Result<Acquired> {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::ServerOptions;
    let pipe = pipe_name(name);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?;
    let first = runtime.block_on(async {
        ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&pipe)
    })?;
    let (sender, events) = desktop_events();
    let serving = sender.clone();
    std::thread::Builder::new()
        .name("muxus-instance".into())
        .spawn(move || {
            runtime.block_on(async move {
                let mut server = first;
                loop {
                    if server.connect().await.is_err() {
                        break;
                    }
                    let Ok(next) = ServerOptions::new()
                        .reject_remote_clients(true)
                        .create(&pipe)
                    else {
                        break;
                    };
                    let mut client = std::mem::replace(&mut server, next);
                    let mut line = String::new();
                    {
                        let mut reader =
                            tokio::io::BufReader::new((&mut client).take(MAX_PAYLOAD_BYTES));
                        if reader.read_line(&mut line).await.is_err() {
                            continue;
                        }
                    }
                    if let Ok(payload) = serde_json::from_str::<InstancePayload>(line.trim_end()) {
                        serving.send(event_for_payload(&payload));
                        let _ = client.write_all(format!("{REPLY}\n").as_bytes()).await;
                    }
                    if serving.is_closed() {
                        break;
                    }
                }
            });
        })?;
    Ok(Acquired::Primary(PrimaryInstance {
        _lock: lock,
        events,
        sender,
    }))
}

#[cfg(windows)]
fn hand_over(_runtime: &Path, name: &str, payload: &InstancePayload) -> Option<bool> {
    let stream = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe_name(name))
        .ok()?;
    Some(send_payload(stream, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(args: &[&str]) -> Vec<String> {
        std::iter::once("muxus")
            .chain(args.iter().copied())
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn trusts_the_structured_launch_only_after_validating_it() {
        let payload = InstancePayload {
            argv: argv(&["--host", "web"]),
            launch: Some(CommandLineLaunch::Connect {
                name: "  root@db.example:2222 ".into(),
            }),
        };
        assert_eq!(
            launch_from_payload(&payload),
            Some(CommandLineLaunch::Connect {
                name: "root@db.example:2222".into()
            })
        );
        // An invalid structured launch falls back to the command line.
        let invalid = InstancePayload {
            argv: argv(&["--host", "web"]),
            launch: Some(CommandLineLaunch::Connect {
                name: "bad host!".into(),
            }),
        };
        assert_eq!(
            launch_from_payload(&invalid),
            Some(CommandLineLaunch::Host { name: "web".into() })
        );
        let link = InstancePayload {
            argv: argv(&["ssh://admin@10.0.0.1:2222"]),
            launch: None,
        };
        assert!(matches!(
            event_for_payload(&link),
            DesktopEvent::Launch(CommandLineLaunch::Url { .. })
        ));
        let bare = InstancePayload {
            argv: argv(&[]),
            launch: None,
        };
        assert_eq!(event_for_payload(&bare), DesktopEvent::Focus);
    }

    #[test]
    fn names_one_instance_per_data_folder() {
        let one = instance_name(Path::new("/scratch/one"));
        assert!(one.starts_with("muxus-rs-") && one.len() == "muxus-rs-".len() + 16);
        #[cfg(unix)]
        assert_eq!(format!("{one}.sock").len(), SOCKET_FILE_LEN);
        assert_eq!(one, instance_name(Path::new("/scratch/one")));
        assert_ne!(one, instance_name(Path::new("/scratch/two")));
    }

    #[cfg(unix)]
    #[test]
    fn a_second_launch_hands_its_command_line_to_the_running_instance() {
        let runtime = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let Acquired::Primary(primary) =
            acquire_in(runtime.path(), data.path(), &argv(&[])).unwrap()
        else {
            panic!("the first launch runs");
        };
        let events = primary.events();
        let second = acquire_in(
            runtime.path(),
            data.path(),
            &argv(&["--connect", "admin@10.0.0.1", "--port", "2222"]),
        )
        .unwrap();
        assert!(matches!(second, Acquired::Secondary { delivered: true }));
        assert_eq!(
            events.recv_blocking(),
            Some(DesktopEvent::Launch(CommandLineLaunch::Connect {
                name: "admin@10.0.0.1:2222".into()
            }))
        );
        let third = acquire_in(runtime.path(), data.path(), &argv(&[])).unwrap();
        assert!(matches!(third, Acquired::Secondary { delivered: true }));
        assert_eq!(events.recv_blocking(), Some(DesktopEvent::Focus));

        // Another data folder is another instance.
        let other = tempfile::tempdir().unwrap();
        assert!(matches!(
            acquire_in(runtime.path(), other.path(), &argv(&[])).unwrap(),
            Acquired::Primary(_)
        ));

        // Once the running instance is gone, the next launch takes over (the stale socket
        // file does not get in the way).
        let socket = runtime
            .path()
            .join(format!("{}.sock", instance_name(data.path())));
        drop(primary);
        std::fs::write(&socket, b"stale").unwrap();
        assert!(matches!(
            acquire_in(runtime.path(), data.path(), &argv(&[])).unwrap(),
            Acquired::Primary(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn takes_over_a_lock_that_outlasts_its_instance() {
        let runtime = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        // What a process spawned as the instance quit still holds until it execs: the lock,
        // and nobody serving the socket.
        let lingering = File::create(
            runtime
                .path()
                .join(format!("{}.lock", instance_name(data.path()))),
        )
        .unwrap();
        lingering.try_lock().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(lingering);
        });
        let started = Instant::now();
        assert!(matches!(
            acquire_in(runtime.path(), data.path(), &argv(&[])).unwrap(),
            Acquired::Primary(_)
        ));
        assert!(started.elapsed() < CONNECT_PATIENCE);
        release.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ignores_garbage_on_the_socket() {
        use std::os::unix::net::UnixStream;
        let runtime = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let Acquired::Primary(primary) =
            acquire_in(runtime.path(), data.path(), &argv(&[])).unwrap()
        else {
            panic!("the first launch runs");
        };
        let socket = runtime
            .path()
            .join(format!("{}.sock", instance_name(data.path())));
        let mut stream = UnixStream::connect(&socket).unwrap();
        stream.write_all(b"not json\n").unwrap();
        let mut reply = String::new();
        let _ = BufReader::new(&stream).read_line(&mut reply);
        assert_eq!(reply, "", "no answer to garbage");
        // A real launch still gets through afterwards.
        assert_eq!(
            hand_over(
                runtime.path(),
                &instance_name(data.path()),
                &InstancePayload {
                    argv: argv(&["--workspace", "Lab"]),
                    launch: None
                }
            ),
            Some(true)
        );
        assert_eq!(
            primary.events().recv_blocking(),
            Some(DesktopEvent::Launch(CommandLineLaunch::Workspace {
                name: "Lab".into()
            }))
        );
    }

    #[cfg(unix)]
    #[test]
    fn waits_for_a_replaced_process_to_exit() {
        let mut child = std::process::Command::new("sleep")
            .arg("0.3")
            .spawn()
            .unwrap();
        let started = Instant::now();
        let pid = child.id();
        let waiter = std::thread::spawn(move || wait_for_exit(pid, Duration::from_secs(5)));
        let _ = child.wait();
        waiter.join().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(250));
        // A process that is gone does not hold anything up.
        let started = Instant::now();
        wait_for_exit(pid, Duration::from_secs(5));
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn falls_back_to_a_short_folder_when_the_socket_path_would_be_too_long() {
        let short = PathBuf::from("/tmp/muxus-rs-501");
        let usual = PathBuf::from("/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T/muxus-rs-501");
        assert_eq!(runtime_dir_within(usual.clone(), short.clone()), usual);
        let deep = PathBuf::from(format!("/private/tmp/{}/muxus-rs-501", "nested/".repeat(8)));
        assert_eq!(runtime_dir_within(deep, short.clone()), short);
        assert!(socket_fits(&short));
    }

    #[cfg(unix)]
    #[test]
    fn a_socket_at_the_longest_path_that_fits_binds() {
        // The test's own temporary folder may already be too deep; start from /tmp.
        let base = tempfile::tempdir_in(SHORT_RUNTIME_BASE).unwrap();
        let pad = MAX_SOCKET_PATH - base.path().as_os_str().len() - SOCKET_FILE_LEN - 2;
        let runtime = base.path().join("d".repeat(pad));
        assert!(socket_fits(&runtime));
        assert!(!socket_fits(&runtime.join("x")));
        let data = tempfile::tempdir().unwrap();
        assert!(matches!(
            acquire_in(&runtime, data.path(), &argv(&[])).unwrap(),
            Acquired::Primary(_)
        ));
    }

    #[test]
    fn reads_chromiums_singleton_lock() {
        assert_eq!(
            parse_singleton_lock("Mac-mini.local-4242"),
            Some(("Mac-mini.local", 4242))
        );
        assert_eq!(parse_singleton_lock("no-pid-here"), None);
        assert_eq!(parse_singleton_lock("4242"), None);
    }

    #[cfg(unix)]
    #[test]
    fn notices_an_electron_instance_on_the_same_data_folder() {
        let data = tempfile::tempdir().unwrap();
        assert_eq!(electron_instance(data.path()), None);

        let host = host_name().expect("host name");
        let lock = data.path().join(ELECTRON_SINGLETON_LOCK);
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        std::os::unix::fs::symlink(format!("{host}-{}", child.id()), &lock).unwrap();
        assert_eq!(electron_instance(data.path()), Some(child.id()));

        // Left behind by a crash: the process is gone.
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(electron_instance(data.path()), None);

        // Held on another host that shares the folder: its pid says nothing here.
        std::fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink("elsewhere.invalid-1", &lock).unwrap();
        assert_eq!(electron_instance(data.path()), None);
    }
}
