//! A Rex server of the machine's own `rex`, kept in scratch folders: the stand-in for the
//! container upstream's `pnpm test:rex` builds (`tests/rex/container`).
//!
//! `rex` finds its server by `XDG_RUNTIME_DIR` (`$XDG_RUNTIME_DIR/rex/server.sock`), and by
//! `REX_SERVER` where that is set. A person who uses Rex has a server of their own running
//! under the real runtime folder, and a command that is given a scratch home alone would
//! talk to it. So everything that runs `rex` for a test gets the whole environment from
//! [`ScratchRex::env`] and nothing else: a scratch home, every XDG folder below the same
//! scratch folder, and no `REX_SERVER`.
//!
//! The file is shared by the integration tests and, through `#[path]`, by the unit tests of
//! `src/rex`: it uses the standard library and `tempfile` alone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

/// The `rex` the tests ask. They are ignored by default: a machine without it cannot run them.
pub const REX: &str = "/usr/bin/rex";

/// The longest path a Unix socket can have on Linux, with its closing zero.
const SOCKET_PATH_LIMIT: usize = 108;

/// The scratch folders of one user's Rex, and the server in them once something starts it.
/// Dropping it stops the server and whatever the server left running.
pub struct ScratchRex {
    dir: TempDir,
    ended: bool,
}

impl ScratchRex {
    /// Scratch folders with no server in them.
    pub fn new() -> Self {
        assert!(Path::new(REX).is_file(), "these tests need {REX}");
        // Below the system's temporary folder: a socket's path has to be short.
        let dir = tempfile::Builder::new()
            .prefix("rex")
            .tempdir()
            .expect("a scratch folder");
        for name in ["home", "run", "state", "data", "config", "cache"] {
            std::fs::create_dir_all(dir.path().join(name)).unwrap();
        }
        {
            use std::os::unix::fs::PermissionsExt;
            let run = dir.path().join("run");
            std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let scratch = Self { dir, ended: false };
        let socket = scratch.socket();
        assert!(
            socket.as_os_str().len() < SOCKET_PATH_LIMIT,
            "{} is too long for a socket",
            socket.display()
        );
        // Rex starts the shell of the account, whatever SHELL says. A new account's shell on
        // Debian and Ubuntu titles its terminal with who and where it is; the scratch home
        // has no start files, so bash and zsh get that one line each (and zsh, which
        // otherwise asks a new user questions, a start file at all).
        //
        // A server Muxus starts is started by the script that asks a host's tools, which
        // sets LC_ALL=C for them (upstream's does the same), and the shells of its sessions
        // inherit that. bash, the shell of upstream's container, passes on bytes that are
        // no characters there. zsh edits its line by the locale's characters and types a
        // question mark for each such byte, so its start file names a locale that has
        // characters of several bytes.
        let home = scratch.home();
        std::fs::write(
            home.join(".bashrc"),
            "PS1='\\[\\e]0;\\u@\\h: \\w\\a\\]\\u@\\h:\\w\\$ '\n",
        )
        .unwrap();
        std::fs::write(home.join(".bash_profile"), ". ~/.bashrc\n").unwrap();
        std::fs::write(
            home.join(".zshrc"),
            "PROMPT='%n@%m:%~%# '\nprecmd() { print -Pn '\\e]0;%n@%m: %~\\a' }\n",
        )
        .unwrap();
        std::fs::write(home.join(".zshenv"), "export LC_ALL=C.UTF-8\n").unwrap();
        scratch
    }

    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn runtime(&self) -> PathBuf {
        self.dir.path().join("run")
    }

    /// Where the server listens once it runs.
    pub fn socket(&self) -> PathBuf {
        self.runtime().join("rex").join("server.sock")
    }

    /// The whole environment of anything that asks this server, or starts it.
    pub fn env(&self) -> HashMap<String, String> {
        let folder = |name: &str| self.dir.path().join(name).to_string_lossy().into_owned();
        let mut env = HashMap::from([
            ("HOME".to_string(), folder("home")),
            ("XDG_RUNTIME_DIR".to_string(), folder("run")),
            ("XDG_STATE_HOME".to_string(), folder("state")),
            ("XDG_DATA_HOME".to_string(), folder("data")),
            ("XDG_CONFIG_HOME".to_string(), folder("config")),
            ("XDG_CACHE_HOME".to_string(), folder("cache")),
            (
                "PATH".to_string(),
                "/usr/local/bin:/usr/bin:/bin".to_string(),
            ),
            ("SHELL".to_string(), "/bin/bash".to_string()),
            ("TERM".to_string(), "xterm-256color".to_string()),
        ]);
        for key in ["USER", "LOGNAME"] {
            if let Ok(value) = std::env::var(key) {
                env.insert(key.to_string(), value);
            }
        }
        env
    }

    /// A command in that environment and no other.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .envs(self.env())
            .current_dir(self.home())
            .stdin(Stdio::null());
        command
    }

    /// Run `rex` with `args`. It never starts a server by itself.
    pub fn rex(&self, args: &[&str]) -> Output {
        self.command(REX)
            .args(["--autostart=false", "--color", "never"])
            .args(args)
            .output()
            .expect("rex runs")
    }

    /// What `rex version` prints.
    pub fn version(&self) -> String {
        String::from_utf8_lossy(&self.rex(&["version"]).stdout).into_owned()
    }

    /// The name of the user the server's shells run as.
    pub fn user(&self) -> String {
        let said = self.command("id").arg("-un").output().expect("id runs");
        String::from_utf8_lossy(&said.stdout).trim().to_string()
    }

    /// The shell the server starts in a new terminal, by its name: the account's.
    pub fn shell(&self) -> String {
        let said = self
            .command("getent")
            .args(["passwd", &self.user()])
            .output()
            .expect("getent runs");
        let entry = String::from_utf8_lossy(&said.stdout).trim().to_string();
        let shell = entry.rsplit(':').next().unwrap_or_default();
        let name = shell.rsplit('/').next().unwrap_or_default();
        assert!(!name.is_empty(), "no shell in {entry:?}");
        name.to_string()
    }

    /// The processes that were started with this scratch runtime folder: the server, the
    /// shells of its sessions and what runs in them.
    pub fn processes(&self) -> Vec<u32> {
        let mark = format!("XDG_RUNTIME_DIR={}", self.runtime().display());
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_string_lossy().parse::<u32>().ok())
            .filter(|pid| *pid != std::process::id())
            .filter(|pid| {
                std::fs::read(format!("/proc/{pid}/environ")).is_ok_and(|environ| {
                    environ
                        .split(|byte| *byte == 0)
                        .any(|entry| entry == mark.as_bytes())
                })
            })
            .collect()
    }

    fn gone_within(&self, limit: Duration) -> bool {
        let start = Instant::now();
        while !self.processes().is_empty() {
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// Stop the server if one runs, and end what it left behind. Returns what is still
    /// there afterwards, which is nothing.
    pub fn stop(&mut self) -> Vec<u32> {
        self.ended = true;
        if self.socket().exists() {
            let _ = self.rex(&["server", "stop"]);
        }
        if !self.gone_within(Duration::from_secs(5)) {
            for signal in ["-TERM", "-KILL"] {
                for pid in self.processes() {
                    let _ = Command::new("kill")
                        .args([signal, &pid.to_string()])
                        .stderr(Stdio::null())
                        .status();
                }
                if self.gone_within(Duration::from_secs(3)) {
                    break;
                }
            }
        }
        self.processes()
    }
}

impl Drop for ScratchRex {
    fn drop(&mut self) {
        if !self.ended {
            self.stop();
        }
    }
}
