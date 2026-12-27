//! The `wsl.exe` of this computer (`systemWslTools`): the programs [`WslDistributions`] asks
//! WSL with, started without a window.
//!
//! [`WslDistributions`]: super::distributions::WslDistributions

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::distributions::{
    MAX_WSL_OUTPUT, QUERY_TIMEOUT, WslCommandOptions, WslCommandResult, WslKeeper, WslTools,
    WslWatchLaunch, decode_wsl_output, wsl_executable, wsl_watch_launch,
};

/// This process's environment, without what is not text.
fn process_environment() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// The `wsl.exe` of this computer, by its full path.
pub fn system_wsl_executable() -> String {
    wsl_executable(&process_environment())
}

/// No window for a program that has none to show (`windowsHide`). Its console is there all
/// the same, hidden, and the programs it starts share it.
fn hide(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Reads what a program prints, as far as it is kept, and says when it has ended or printed
/// more than that.
fn collect(
    mut pipe: impl Read + Send + 'static,
    printed: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Sender<bool>,
) {
    std::thread::spawn(move || {
        let mut chunk = [0_u8; 8192];
        let whole = loop {
            match pipe.read(&mut chunk) {
                Ok(0) | Err(_) => break true,
                Ok(read) => {
                    let mut printed = lock(&printed);
                    let room = MAX_WSL_OUTPUT.saturating_sub(printed.len());
                    printed.extend_from_slice(&chunk[..read.min(room)]);
                    if read > room {
                        break false;
                    }
                }
            }
        };
        let _ = done.send(whole);
    });
}

/// Run `program` to its end and give back what it printed. It is stopped when it takes
/// longer than the options allow or prints more than [`MAX_WSL_OUTPUT`], and has no exit
/// code then, as when it could not be started.
pub fn run_command(program: &str, args: &[String], options: WslCommandOptions) -> WslCommandResult {
    let timeout = options.timeout.unwrap_or(QUERY_TIMEOUT);
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(options.env)
        .env("WSL_UTF8", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    hide(&mut command);
    let Ok(mut child) = command.spawn() else {
        return WslCommandResult::default();
    };
    let deadline = Instant::now() + timeout;
    if let Some(mut stdin) = child.stdin.take() {
        // Written while the output is read, so a full pipe never stalls it.
        let input = options.input;
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let (done, ended) = mpsc::channel();
    let stdout = Arc::new(Mutex::new(Vec::new()));
    let stderr = Arc::new(Mutex::new(Vec::new()));
    let mut reading = 0;
    if let Some(pipe) = child.stdout.take() {
        collect(pipe, stdout.clone(), done.clone());
        reading += 1;
    }
    if let Some(pipe) = child.stderr.take() {
        collect(pipe, stderr.clone(), done.clone());
        reading += 1;
    }
    drop(done);
    let mut stopped = false;
    while reading > 0 && !stopped {
        let left = deadline.saturating_duration_since(Instant::now());
        match ended.recv_timeout(left) {
            Ok(true) => reading -= 1,
            Ok(false) | Err(_) => stopped = true,
        }
    }
    let code = loop {
        if stopped {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => stopped = true,
        }
    };
    let printed = |pipe: &Mutex<Vec<u8>>| decode_wsl_output(&lock(pipe));
    WslCommandResult {
        code,
        stdout: printed(&stdout),
        stderr: printed(&stderr),
    }
}

type Listener = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Ending {
    ended: bool,
    listeners: Vec<Listener>,
}

/// Who is told when a program has ended, or could not be started.
#[derive(Default)]
struct Endings(Mutex<Ending>);

impl Endings {
    fn listen(&self, listener: Listener) {
        let mut ending = lock(&self.0);
        if ending.ended {
            drop(ending);
            listener();
        } else {
            ending.listeners.push(listener);
        }
    }

    fn ended(&self) {
        let listeners = {
            let mut ending = lock(&self.0);
            ending.ended = true;
            std::mem::take(&mut ending.listeners)
        };
        for listener in listeners {
            listener();
        }
    }
}

/// A program that runs until the pipe it reads from is closed.
struct HeldProcess {
    input: Mutex<Option<ChildStdin>>,
    endings: Arc<Endings>,
}

impl WslKeeper for HeldProcess {
    fn release(&self) {
        lock(&self.input).take();
    }

    fn on_exit(&self, listener: Listener) {
        self.endings.listen(listener);
    }
}

/// Start a program that keeps a distribution running until its input is closed
/// (`program -d <distribution> --exec cat`). It waits on a pipe only Muxus holds, so it ends
/// with Muxus however that ends.
pub fn hold_with(program: &str, distribution: &str) -> Arc<dyn WslKeeper> {
    let mut command = Command::new(program);
    command
        .args(["-d", distribution, "--exec", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide(&mut command);
    let endings = Arc::new(Endings::default());
    let input = match command.spawn() {
        Ok(mut child) => {
            let input = child.stdin.take();
            let endings = endings.clone();
            std::thread::spawn(move || {
                let _ = child.wait();
                endings.ended();
            });
            input
        }
        Err(_) => {
            endings.ended();
            None
        }
    };
    Arc::new(HeldProcess {
        input: Mutex::new(input),
        endings,
    })
}

/// A program left to itself: it is looked at now and then, to tell when it has left.
struct WatchedProcess {
    child: Arc<Mutex<Option<Child>>>,
    endings: Arc<Endings>,
}

impl WslKeeper for WatchedProcess {
    fn release(&self) {
        if let Some(child) = lock(&self.child).as_mut() {
            let _ = child.kill();
        }
    }

    fn on_exit(&self, listener: Listener) {
        self.endings.listen(listener);
    }
}

/// A watcher that finds another one there leaves within moments, and is looked at often
/// until then; one that stays is looked at seldom.
const WATCH_LOOK_EARLY: Duration = Duration::from_millis(100);
const WATCH_LOOK: Duration = Duration::from_secs(1);
const WATCH_EARLY: Duration = Duration::from_secs(10);

/// Start a watcher as its launch says: hidden, with no input and nothing read of what it
/// prints, so that nothing ties it to Muxus.
pub fn watch_with(launch: &WslWatchLaunch) -> Arc<dyn WslKeeper> {
    let mut command = Command::new(&launch.file);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if launch.verbatim {
            for argument in &launch.args {
                command.raw_arg(argument);
            }
        } else {
            command.args(&launch.args);
        }
    }
    #[cfg(not(windows))]
    command.args(&launch.args);
    if let Some(env) = &launch.env {
        command.env_clear().envs(env);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide(&mut command);
    let endings = Arc::new(Endings::default());
    let child = Arc::new(Mutex::new(command.spawn().ok()));
    if lock(&child).is_none() {
        endings.ended();
    } else {
        let (child, endings) = (child.clone(), endings.clone());
        std::thread::spawn(move || {
            let started = Instant::now();
            loop {
                let left = match lock(&child).as_mut() {
                    Some(running) => !matches!(running.try_wait(), Ok(None)),
                    None => true,
                };
                if left {
                    break;
                }
                std::thread::sleep(if started.elapsed() < WATCH_EARLY {
                    WATCH_LOOK_EARLY
                } else {
                    WATCH_LOOK
                });
            }
            lock(&child).take();
            endings.ended();
        });
    }
    Arc::new(WatchedProcess { child, endings })
}

/// The `wsl.exe` of this computer.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWslTools;

impl WslTools for SystemWslTools {
    fn run(&self, args: &[String], options: WslCommandOptions) -> WslCommandResult {
        run_command(&system_wsl_executable(), args, options)
    }

    fn hold(&self, distribution: &str) -> Arc<dyn WslKeeper> {
        hold_with(&system_wsl_executable(), distribution)
    }

    fn watch(&self, distribution: &str, script: &str) -> Arc<dyn WslKeeper> {
        watch_with(&wsl_watch_launch(
            distribution,
            script,
            &process_environment(),
        ))
    }
}
