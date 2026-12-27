//! The demo hosts' shells, run locally: what `hack/demo-env.mjs` serves over
//! its loopback sshds, without the SSH. Each demo host gets a scratch
//! "remote" home with the same files, prompt and helper commands
//! (`status`, `tailaccess`), and its shell is `bash --noprofile --rcfile
//! <home>/.muxus-demo-rc -i` with the same environment, so a terminal shows
//! byte for byte what the documentation screenshots show.
//!
//! [`DemoSource`] pairs these shells with the demo catalog and with the
//! invented readings of [`crate::model::demo_stats`]. For the scenes that are
//! about a question (`host-key`, `auth-prompt`) the host asks it before its
//! shell starts, over the session's own messages, as a real dial does. It is a
//! development aid for screenshots (`MUXUS_SCENE`), never the real backend.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use muxus_core::api::HostStatsResponse;
use muxus_core::protocol::{
    AuthPromptField, AuthPromptInfo, AuthPromptPurpose, ExitReason, HostKeyChallenge, LocalProfile,
    TerminalClientMessage, TerminalProfile, TerminalServerMessage, TrustState,
};
use muxus_core::stream::TerminalSize;
use muxus_local::{LocalEnvironment, spawn_local_pty};

use crate::data_source::{DataSource, LoginEnvironment, connect_size, open_local_shell};
use crate::model::Catalog;
use crate::model::demo::demo_catalog;
use crate::model::demo_stats::{DEMO_CLOCK_MS, Moment, dark_run, demo_stats, scene_moment};
use crate::session::{BoxFuture, LinkEvent, LinkInput, LinkReader, LinkWriter, SessionLink};

/// `DEMO_HOSTS`: alias, user and prompt.
const DEMO_SHELL_HOSTS: [(&str, &str, &str); 8] = [
    ("web-01", "deploy", "web-01"),
    ("web-02", "deploy", "web-02"),
    ("cache-01", "deploy", "cache-01"),
    ("bastion", "jump", "bastion"),
    ("db-01", "postgres", "db-01"),
    ("build-01", "ci", "build-01"),
    ("lab-leaf-01", "admin", "leaf-01"),
    ("lab-spine-01", "admin", "spine-01"),
];

/// `SHELL_RC` with `__USER__` and `__HOST__` filled in.
fn shell_rc(user: &str, host: &str) -> String {
    format!(
        r#"
export PATH="$HOME/bin:$PATH"
export PS1='\[\e[38;5;114m\]{user}@{host}\[\e[0m\]:\[\e[38;5;75m\]\w\[\e[0m\]\$ '
alias ls='ls --color=auto'
# The scratch files belong to whoever runs the capture; screenshots should not
# say so, and the demo host has its own user anyway.
ll() {{
  command ls -lh --color=auto "$@" | sed -E "s/ $(id -un) +$(id -gn) / {user} {user} /"
}}
# The window follows the shell's folder. The sandbox's sshd reports the scratch home as
# /home/{user} (it rewrites the path in what the shell prints), so the folder is told so.
__muxus_demo_cwd() {{
  case "$PWD" in
    "$HOME"*) printf '\e]7;file://%s%s\a' "$HOSTNAME" "/home/{user}${{PWD#"$HOME"}}" ;;
    *) printf '\e]7;file://%s%s\a' "$HOSTNAME" "$PWD" ;;
  esac
}}
PROMPT_COMMAND=__muxus_demo_cwd
printf '\e[2J\e[H'
"#
    )
}

/// `demoCommands`: the helpers the screenshots run.
fn demo_commands(prompt: &str) -> [(&'static str, String); 2] {
    [
        (
            "status",
            format!(
                r#"#!/usr/bin/env bash
printf '\e[1m%-18s %-9s %-8s %s\e[0m\n' UNIT STATE CPU MEMORY
printf '%-18s \e[32m%-9s\e[0m %-8s %s\n' edge.service active 3.1% 218M
printf '%-18s \e[32m%-9s\e[0m %-8s %s\n' nginx.service active 0.4% 24M
printf '%-18s \e[32m%-9s\e[0m %-8s %s\n' node-exporter active 0.2% 18M
printf '%-18s \e[33m%-9s\e[0m %-8s %s\n' backup.timer waiting - -
echo
printf 'host      \e[1m{prompt}\e[0m   uptime \e[1m12 days\e[0m   load \e[1m0.31 0.28 0.22\e[0m\n'
"#
            ),
        ),
        (
            "tailaccess",
            "#!/usr/bin/env bash\ntail -n 12 \"$HOME/logs/access.log\"\n".to_string(),
        ),
    ]
}

/// `REMOTE_TREE['web-01']`, or the default tree of the other hosts.
fn remote_tree(alias: &str, prompt: &str) -> Vec<(String, String)> {
    if alias != "web-01" {
        return vec![
            (
                "README.md".into(),
                format!("# {prompt}\n\nDemo host used by the Muxus documentation screenshots.\n"),
            ),
            ("notes.txt".into(), "nothing to see here\n".into()),
            (
                "src/main.go".into(),
                "package main\n\nfunc main() {}\n".into(),
            ),
            ("logs/access.log".into(), "demo\n".into()),
        ];
    }
    let access_log: Vec<String> = (0..40)
        .map(|i| {
            format!(
                "10.20.{}.{} - - [12/Mar/2026:09:{:02}:11] \"GET /healthz HTTP/1.1\" 200 12",
                i % 5,
                i + 3,
                i % 60
            )
        })
        .collect();
    vec![
        (
            "docker-compose.yml".into(),
            r#"services:
  edge:
    image: ghcr.io/acme/edge:2.8.1
    restart: unless-stopped
    ports:
      - "80:8080"
    environment:
      LOG_LEVEL: info
      UPSTREAM: http://cache-01:6379
    healthcheck:
      test: ["CMD", "curl", "-fsS", "http://localhost:8080/healthz"]
      interval: 10s
"#
            .into(),
        ),
        (
            "deploy.sh".into(),
            r#"#!/usr/bin/env bash
set -euo pipefail

RELEASE="${1:-latest}"
echo "==> pulling edge:${RELEASE}"
docker compose pull edge
echo "==> restarting"
docker compose up -d --no-deps edge
docker compose ps
"#
            .into(),
        ),
        (
            "README.md".into(),
            r#"# web-01

Front-end node behind the load balancer.

- `deploy.sh <tag>` rolls a new edge release
- `docker compose logs -f edge` tails the access log
- metrics: http://web-01:9100/metrics
"#
            .into(),
        ),
        (
            "conf/nginx.conf".into(),
            r#"worker_processes auto;

events { worker_connections 4096; }

http {
    access_log /var/log/nginx/access.log combined;
    sendfile on;

    upstream edge {
        server 127.0.0.1:8080 max_fails=3 fail_timeout=15s;
    }

    server {
        listen 80;
        server_name web-01;

        location / {
            proxy_pass http://edge;
            proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        }
    }
}
"#
            .into(),
        ),
        (
            "conf/edge.env".into(),
            "LOG_LEVEL=info\nUPSTREAM=http://cache-01:6379\nTIMEOUT=5s\n".into(),
        ),
        ("logs/access.log".into(), access_log.join("\n")),
        (
            "logs/error.log".into(),
            "no errors in the last 24h\n".into(),
        ),
    ]
}

/// The moment the documentation's demo files carry (Dec 22 16:06, shown in
/// UTC by the demo shell), so `ll` lists the same dates. The dark pictures are of a run
/// four minutes later.
fn demo_mtime(dark: bool) -> SystemTime {
    // 2026-12-22T16:06:00Z
    let light = SystemTime::UNIX_EPOCH + Duration::from_secs(1_797_955_560);
    if dark {
        light + Duration::from_secs(240)
    } else {
        light
    }
}

/// The modes `ll` lists in the documentation, whose files were written with a umask of 002:
/// `-rw-rw-r--` for a file, `drwxrwxr-x` for a folder. The helper commands are executable.
const FILE_MODE: u32 = 0o664;
const COMMAND_MODE: u32 = 0o755;
const FOLDER_MODE: u32 = 0o775;

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

fn write_file(path: &Path, content: &str, executable: bool) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    set_mode(path, if executable { COMMAND_MODE } else { FILE_MODE })
}

/// Every directory under `root`, deepest first, then `root` itself.
fn directories(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend(directories(&path));
            }
        }
    }
    out.push(root.to_path_buf());
    out
}

/// Build one host's scratch home (`buildHome` for one host) and return its root.
pub fn build_demo_home(base: &Path, alias: &str) -> io::Result<Option<PathBuf>> {
    let Some((_, user, prompt)) = DEMO_SHELL_HOSTS
        .iter()
        .find(|(candidate, _, _)| *candidate == alias)
    else {
        return Ok(None);
    };
    let root = base.join(alias);
    let rc = shell_rc(user, prompt);
    for (name, content) in remote_tree(alias, prompt) {
        write_file(&root.join(name), &content, false)?;
    }
    if alias == "web-01" {
        fs::create_dir_all(root.join("backups"))?;
    }
    write_file(&root.join(".muxus-demo-rc"), &rc, false)?;
    write_file(&root.join(".bash_profile"), &rc, false)?;
    write_file(&root.join(".sudo_as_admin_successful"), "", false)?;
    for (name, script) in demo_commands(prompt) {
        write_file(&root.join("bin").join(name), &script, true)?;
    }
    // macOS keeps temp folders behind a symlink (/var is /private/var). The shell's working
    // directory is the resolved path, so HOME has to be as well or the prompt shows it in full
    // instead of `~`.
    #[cfg(unix)]
    let root = fs::canonicalize(&root)?;
    // The listing the screenshots show carries the capture's dates.
    let mtime = demo_mtime(dark_run());
    for dir in directories(&root) {
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if let Ok(file) = fs::File::options().write(true).open(entry.path()) {
                    let _ = file.set_modified(mtime);
                }
            }
        }
    }
    for dir in directories(&root) {
        // The scratch folder is this user's, whatever its umask made of it.
        let _ = set_mode(&dir, FOLDER_MODE);
        if let Ok(file) = fs::File::open(&dir) {
            let _ = file.set_modified(mtime);
        }
    }
    Ok(Some(root))
}

/// The profile and environment that start a demo host's shell in `root`.
pub fn demo_shell(root: &Path, prompt: &str) -> (LocalProfile, LocalEnvironment) {
    let rc = root.join(".muxus-demo-rc").display().to_string();
    let profile = LocalProfile {
        shell: Some("/bin/bash".into()),
        args: Some(vec![
            "--noprofile".into(),
            "--rcfile".into(),
            rc,
            "-i".into(),
        ]),
        cwd: Some(root.display().to_string()),
        startup_command: None,
        environment: None,
    };
    let vars: HashMap<String, String> = [
        ("PATH", "/usr/local/bin:/usr/bin:/bin"),
        ("TERM", "xterm-256color"),
        ("LANG", "C.UTF-8"),
        ("SHELL", "/bin/bash"),
        // macOS's bash otherwise opens with a note that zsh is the default shell now.
        ("BASH_SILENCE_DEPRECATION_WARNING", "1"),
        ("HOSTNAME", prompt),
        ("MUXUS_DEMO", "1"),
        ("TZ", "UTC"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .chain([("HOME".to_string(), root.display().to_string())])
    .collect();
    let environment = LocalEnvironment {
        vars,
        integration_root: None,
        platform: muxus_local::Platform::current(),
        system_locale: None,
    };
    (profile, environment)
}

/// What a demo host asks before its shell starts: the sandbox's sshd of `hack/capture.mjs`
/// whose key was forgotten (`host-key`), and the bastion's one-time code (`auth-prompt`).
#[derive(Clone, Debug, PartialEq)]
pub enum DemoQuestion {
    HostKey(HostKeyChallenge),
    Auth(AuthPromptInfo),
}

impl DemoQuestion {
    /// The host's key is not known yet (`host-key`: build-01 after `known_hosts` was emptied).
    pub fn unknown_host_key(hostname: &str) -> Self {
        DemoQuestion::HostKey(HostKeyChallenge {
            host: hostname.into(),
            port: 22,
            key_type: "ssh-ed25519".into(),
            // The sandbox makes a new key every run, and the two pictures are of two runs:
            // each shows the key of its own.
            fingerprint: if dark_run() {
                "SHA256:pqP7LDg5G5xLkDlJz8rAHi2M0WXN1rmNlnKXyxuySFY"
            } else {
                "SHA256:WPwiIBIT6e66UZKnGKsk/Tm4HgyQpzzKxIQynX/xnHs"
            }
            .into(),
            state: TrustState::New,
            previous: None,
            hop: None,
            destination: None,
        })
    }

    /// The keyboard-interactive question of the demo's bastion (`startSshd`).
    pub fn one_time_code(host: &str) -> Self {
        DemoQuestion::Auth(AuthPromptInfo {
            name: Some("Two-factor authentication".into()),
            instructions: Some("This host requires a one-time code.".into()),
            host: Some(host.into()),
            purpose: Some(AuthPromptPurpose::Authentication),
            prompts: vec![AuthPromptField {
                prompt: "Verification code: ".into(),
                echo: false,
            }],
            ..Default::default()
        })
    }

    fn message(&self) -> TerminalServerMessage {
        match self {
            DemoQuestion::HostKey(challenge) => TerminalServerMessage::HostKey(challenge.clone()),
            DemoQuestion::Auth(prompt) => TerminalServerMessage::AuthPrompt(prompt.clone()),
        }
    }
}

/// The scenes whose host asks something, and what it asks.
fn scene_question(scene: &str) -> Option<(&'static str, DemoQuestion)> {
    match scene {
        "host-key" => Some((
            "build-01",
            DemoQuestion::unknown_host_key("build-01.lab.internal"),
        )),
        "auth-prompt" => Some(("bastion", DemoQuestion::one_time_code("bastion"))),
        _ => None,
    }
}

/// The connection of a demo host's shell: the host is read back from it for the readings.
fn demo_conn_id(alias: &str, process: u32) -> String {
    format!("demo-{alias}-{process}")
}

/// The demo host a connection of [`demo_conn_id`] belongs to.
fn conn_alias(conn_id: &str) -> Option<&str> {
    let rest = conn_id.strip_prefix("demo-")?;
    rest.rsplit_once('-').map(|(alias, _)| alias)
}

/// A demo host's shell as a session, under a connection that names the host.
fn open_demo_shell(
    alias: &str,
    profile: &LocalProfile,
    size: TerminalSize,
    environment: &LocalEnvironment,
) -> SessionLink {
    match spawn_local_pty(profile, size, environment, None) {
        Ok(pty) => {
            let process = pty.process_id.unwrap_or_else(std::process::id);
            SessionLink::from_transport(pty.channels, demo_conn_id(alias, process))
        }
        Err(err) => SessionLink::failed(format!("Could not start the demo host's shell: {err}")),
    }
}

/// Starts the shell once the question is answered, at the size the terminal has by then.
type OpenShell = Box<dyn FnOnce(TerminalSize) -> SessionLink + Send>;

/// The shell's sending half, once there is a shell. Both halves of an asking session hold it.
type ShellWriter = Arc<Mutex<Option<Arc<dyn LinkWriter>>>>;

/// A session that asks before it starts: `Connecting to …`, the question, and after a yes
/// the host's shell. A no ends it the way a refused dial ends.
struct AskingReader {
    queued: VecDeque<LinkEvent>,
    answers: async_channel::Receiver<LinkInput>,
    open: Option<OpenShell>,
    size: TerminalSize,
    shell: Option<Box<dyn LinkReader>>,
    writer: ShellWriter,
    done: bool,
}

impl AskingReader {
    /// Take what the window sent while the question is open.
    fn take(&mut self, input: LinkInput) {
        let refused = |message: &str| {
            [
                LinkEvent::message(TerminalServerMessage::Exit {
                    code: Some(1),
                    message: Some(message.into()),
                    reason: ExitReason::Failed,
                    unanswered: None,
                }),
                LinkEvent::Closed { reason: None },
            ]
        };
        match input {
            LinkInput::Close => {
                self.queued.push_back(LinkEvent::Closed { reason: None });
                self.done = true;
            }
            LinkInput::Data(_) => {}
            LinkInput::Message(message) => match *message {
                TerminalClientMessage::Resize { cols, rows } => {
                    self.size.cols = cols.clamp(1, u32::from(u16::MAX)) as u16;
                    self.size.rows = rows.clamp(1, u32::from(u16::MAX)) as u16;
                }
                TerminalClientMessage::HostKeyResponse { accept: false } => {
                    self.queued.extend(refused("Host key verification failed."));
                    self.done = true;
                }
                TerminalClientMessage::AuthResponse(response) if response.skipped == Some(true) => {
                    self.queued.extend(refused("Authentication was cancelled."));
                    self.done = true;
                }
                TerminalClientMessage::HostKeyResponse { accept: true }
                | TerminalClientMessage::AuthResponse(_) => self.start(),
                _ => {}
            },
        }
    }

    /// The answer was a yes: the shell starts, and what the window sends goes to it from now on.
    fn start(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        // Held across the start, so nothing the window sends meanwhile is left in the queue.
        let mut writer = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while let Ok(input) = self.answers.try_recv() {
            if let LinkInput::Message(message) = input
                && let TerminalClientMessage::Resize { cols, rows } = *message
            {
                self.size.cols = cols.clamp(1, u32::from(u16::MAX)) as u16;
                self.size.rows = rows.clamp(1, u32::from(u16::MAX)) as u16;
            }
        }
        let link = open(self.size);
        *writer = Some(link.writer);
        self.shell = Some(link.reader);
    }
}

impl LinkReader for AskingReader {
    fn next_event(&mut self) -> BoxFuture<'_, Option<LinkEvent>> {
        Box::pin(async move {
            loop {
                if let Some(event) = self.queued.pop_front() {
                    return Some(event);
                }
                if self.done {
                    return None;
                }
                if let Some(shell) = &mut self.shell {
                    return shell.next_event().await;
                }
                match self.answers.recv().await {
                    Ok(input) => self.take(input),
                    Err(_) => {
                        self.done = true;
                        return Some(LinkEvent::Closed { reason: None });
                    }
                }
            }
        })
    }

    fn try_next_event(&mut self) -> Option<LinkEvent> {
        loop {
            if let Some(event) = self.queued.pop_front() {
                return Some(event);
            }
            if self.done {
                return None;
            }
            if let Some(shell) = &mut self.shell {
                return shell.try_next_event();
            }
            match self.answers.try_recv() {
                Ok(input) => self.take(input),
                Err(_) => return None,
            }
        }
    }
}

struct AskingWriter {
    answers: async_channel::Sender<LinkInput>,
    shell: ShellWriter,
}

impl LinkWriter for AskingWriter {
    fn send(&self, input: LinkInput) -> BoxFuture<'static, bool> {
        let shell = self
            .shell
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match shell.as_ref() {
            Some(shell) => shell.send(input),
            None => {
                // The queue has no bound, so this never waits.
                let queued = self.answers.try_send(input).is_ok();
                Box::pin(async move { queued })
            }
        }
    }
}

/// A session of `address` that asks `question` before `open` starts its shell.
fn asking_link(
    address: &str,
    question: &DemoQuestion,
    size: TerminalSize,
    open: OpenShell,
) -> SessionLink {
    let (answers_tx, answers_rx) = async_channel::unbounded();
    let writer: ShellWriter = Arc::default();
    let queued = VecDeque::from([
        // `io.status` of the connection manager, which the terminal shows while it waits.
        LinkEvent::message(TerminalServerMessage::Status {
            message: format!("Connecting to {address} …"),
            transient: Some(true),
        }),
        LinkEvent::message(question.message()),
    ]);
    SessionLink {
        reader: Box::new(AskingReader {
            queued,
            answers: answers_rx,
            open: Some(open),
            size,
            shell: None,
            writer: writer.clone(),
            done: false,
        }),
        writer: Arc::new(AskingWriter {
            answers: answers_tx,
            shell: writer,
        }),
    }
}

/// The demo catalog, with each demo host's shell run locally.
pub struct DemoSource {
    base: PathBuf,
    login: LoginEnvironment,
    catalog: Catalog,
    /// The host that asks before its shell starts, and what it asks.
    question: Option<(&'static str, DemoQuestion)>,
    /// See [`scene_moment`].
    moment: Moment,
    /// The demo's clock runs on from [`DEMO_CLOCK_MS`] since the source was made.
    started: Instant,
}

impl DemoSource {
    /// `base` holds the demo homes (a scratch directory).
    pub fn new(base: PathBuf, login: LoginEnvironment) -> Self {
        Self {
            base,
            login,
            catalog: demo_catalog(),
            question: None,
            moment: Moment::USUAL,
            started: Instant::now(),
        }
    }

    /// Serve `catalog` instead of the plain demo catalog.
    pub fn with_catalog(mut self, catalog: Catalog) -> Self {
        self.catalog = catalog;
        self
    }

    /// What the scene `scene` (`MUXUS_SCENE`) needs of its hosts: the question one of them
    /// asks before its shell starts, and the readings the picture caught.
    pub fn for_scene(mut self, scene: &str) -> Self {
        self.question = scene_question(scene);
        self.moment = scene_moment(scene, dark_run());
        self
    }

    fn local_environment(&self) -> LocalEnvironment {
        LocalEnvironment {
            vars: self.login.vars(),
            ..LocalEnvironment::current()
        }
    }

    fn now_ms(&self) -> i64 {
        DEMO_CLOCK_MS + self.started.elapsed().as_millis() as i64
    }

    /// `user@hostname:port` of a demo host, as the dial names it.
    fn address(&self, alias: &str) -> String {
        self.catalog
            .ssh
            .hosts
            .iter()
            .find(|host| host.alias == alias)
            .map(|host| {
                let resolved = &host.resolved;
                let user = resolved.user.as_deref().unwrap_or("demo");
                format!("{user}@{}:{}", resolved.hostname, resolved.port)
            })
            .unwrap_or_else(|| alias.to_string())
    }
}

impl DataSource for DemoSource {
    fn load_catalog(&self) -> BoxFuture<'static, Result<Catalog, String>> {
        let catalog = self.catalog.clone();
        Box::pin(async move { Ok(catalog) })
    }

    fn open_terminal(&self, connect: TerminalClientMessage) -> SessionLink {
        let size = connect_size(&connect);
        let TerminalClientMessage::Connect { profile, .. } = connect else {
            return SessionLink::failed("This session cannot be reattached.");
        };
        match profile {
            TerminalProfile::Local(profile) => {
                open_local_shell(&profile, size, &self.local_environment())
            }
            TerminalProfile::Ssh(ssh) => {
                let prompt = DEMO_SHELL_HOSTS
                    .iter()
                    .find(|(alias, _, _)| *alias == ssh.target)
                    .map(|(_, _, prompt)| *prompt);
                match (prompt, build_demo_home(&self.base, &ssh.target)) {
                    (Some(prompt), Ok(Some(root))) => {
                        let (profile, environment) = demo_shell(&root, prompt);
                        let alias = ssh.target.clone();
                        let question = self
                            .question
                            .as_ref()
                            .filter(|(asking, _)| *asking == alias)
                            .map(|(_, question)| question);
                        match question {
                            Some(question) => asking_link(
                                &self.address(&alias),
                                question,
                                size,
                                Box::new(move |size| {
                                    open_demo_shell(&alias, &profile, size, &environment)
                                }),
                            ),
                            None => open_demo_shell(&alias, &profile, size, &environment),
                        }
                    }
                    (_, Err(err)) => {
                        SessionLink::failed(format!("Could not prepare the demo host: {err}"))
                    }
                    _ => {
                        SessionLink::failed(format!("{} is not one of the demo hosts.", ssh.target))
                    }
                }
            }
            _ => SessionLink::failed("The demo serves SSH hosts and local shells only."),
        }
    }

    fn supports(&self, profile: &TerminalProfile) -> bool {
        matches!(profile, TerminalProfile::Local(_) | TerminalProfile::Ssh(_))
    }

    /// `installCaptureFakes`: every reading is an invented one, of the host the connection
    /// is of, or of the "workstation" local shells claim to run on.
    fn host_stats(&self, conn_id: Option<&str>) -> Option<HostStatsResponse> {
        let name = match conn_id {
            None => "local",
            Some(conn_id) => conn_alias(conn_id)?,
        };
        Some(demo_stats(name, self.now_ms(), self.moment))
    }
}

#[cfg(test)]
mod tests {
    use futures_lite::future::block_on;

    use super::*;

    #[test]
    fn builds_the_web_01_home_the_screenshots_list() {
        let base = tempfile::tempdir().unwrap();
        let root = build_demo_home(base.path(), "web-01").unwrap().unwrap();
        for name in [
            "README.md",
            "deploy.sh",
            "docker-compose.yml",
            "conf/nginx.conf",
            "conf/edge.env",
            "logs/access.log",
            "bin/status",
            ".muxus-demo-rc",
        ] {
            assert!(root.join(name).is_file(), "{name}");
        }
        assert!(root.join("backups").is_dir());
        // The sizes `ll` shows in the documentation.
        assert_eq!(fs::metadata(root.join("README.md")).unwrap().len(), 188);
        assert_eq!(fs::metadata(root.join("deploy.sh")).unwrap().len(), 198);
        assert_eq!(
            fs::metadata(root.join("docker-compose.yml")).unwrap().len(),
            292
        );
        assert_eq!(
            fs::metadata(root.join("README.md"))
                .unwrap()
                .modified()
                .unwrap(),
            demo_mtime(false)
        );
        assert_eq!(
            fs::metadata(root.join("conf/nginx.conf")).unwrap().len(),
            433
        );
        assert!(build_demo_home(base.path(), "unknown").unwrap().is_none());
    }

    /// `-rw-rw-r--` and `drwxrwxr-x`, dated Dec 22 16:06, as `ll` lists them in the pictures.
    #[cfg(unix)]
    #[test]
    fn gives_the_home_the_modes_and_the_date_the_screenshots_list() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let root = build_demo_home(base.path(), "web-01").unwrap().unwrap();
        let mode = |name: &str| fs::metadata(root.join(name)).unwrap().permissions().mode() & 0o777;
        for file in ["README.md", "deploy.sh", "conf/edge.env"] {
            assert_eq!(mode(file), 0o664, "{file}");
        }
        for folder in ["backups", "bin", "conf", "logs"] {
            assert_eq!(mode(folder), 0o775, "{folder}");
            assert_eq!(
                fs::metadata(root.join(folder)).unwrap().modified().unwrap(),
                demo_mtime(false),
                "{folder}"
            );
        }
        assert_eq!(mode("bin/status"), 0o755);
        let seconds = |dark| {
            demo_mtime(dark)
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_secs()
        };
        // 2026-12-22, 16:06, and 16:10 in the dark pictures.
        assert_eq!(seconds(false) / 86_400, 20_809);
        assert_eq!(seconds(false) % 86_400, 16 * 3600 + 6 * 60);
        assert_eq!(seconds(true) % 86_400, 16 * 3600 + 10 * 60);
    }

    #[test]
    fn fills_the_prompt_into_the_shell_rc() {
        let rc = shell_rc("deploy", "web-01");
        assert!(rc.contains(r"\]deploy@web-01\["));
        assert!(rc.contains("/ deploy deploy /"));
        // The folder the window is told: the scratch home reads as the demo user's.
        assert!(rc.contains(r#""/home/deploy${PWD#"$HOME"}""#));
        assert!(rc.contains("PROMPT_COMMAND=__muxus_demo_cwd"));
    }

    fn connect(target: &str) -> TerminalClientMessage {
        TerminalClientMessage::Connect {
            profile: TerminalProfile::Ssh(muxus_core::protocol::SshProfile::new(target)),
            fresh_transport: None,
            title: None,
            cwd: None,
            cols: 100,
            rows: 30,
            logging: None,
            unattended: None,
        }
    }

    fn source(scene: &str) -> (tempfile::TempDir, DemoSource) {
        let base = tempfile::tempdir().unwrap();
        let source = DemoSource::new(base.path().to_path_buf(), LoginEnvironment::current())
            .for_scene(scene);
        (base, source)
    }

    /// The status bar asks by connection; the demo's connections name their host.
    #[test]
    fn reads_the_host_of_a_connection_and_this_computer() {
        let (_base, source) = source("overview");
        let hostname = |conn_id: Option<&str>| match source.host_stats(conn_id) {
            Some(HostStatsResponse::Ok { sample, .. }) => sample.hostname,
            _ => None,
        };
        let conn_id = demo_conn_id("cache-01", 4242);
        assert_eq!(conn_alias(&conn_id), Some("cache-01"));
        assert_eq!(hostname(Some(&conn_id)).as_deref(), Some("cache-01"));
        assert_eq!(hostname(None).as_deref(), Some("workstation"));
        // A connection that is not a demo host's has no reading.
        assert_eq!(hostname(Some("local-4242")), None);
    }

    fn message(event: Option<LinkEvent>) -> TerminalServerMessage {
        match event {
            Some(LinkEvent::Message(message)) => *message,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    /// `host-key` of capture.mjs: build-01 says where it connects to, then asks about its key.
    #[test]
    fn the_host_key_scene_asks_about_the_key_of_build_01() {
        let (_base, source) = source("host-key");
        let mut link = source.open_terminal(connect("build-01"));
        assert_eq!(
            message(link.reader.try_next_event()),
            TerminalServerMessage::Status {
                message: "Connecting to ci@build-01.lab.internal:22 …".into(),
                transient: Some(true),
            }
        );
        let TerminalServerMessage::HostKey(challenge) = message(link.reader.try_next_event())
        else {
            panic!("expected the host key challenge");
        };
        assert_eq!(challenge.host, "build-01.lab.internal");
        assert_eq!((challenge.port, challenge.state), (22, TrustState::New));
        assert_eq!(challenge.key_type, "ssh-ed25519");
        // Nothing more until the answer; a no ends the session as a refused dial does.
        assert_eq!(link.reader.try_next_event(), None);
        block_on(
            link.writer
                .send(LinkInput::message(TerminalClientMessage::HostKeyResponse {
                    accept: false,
                })),
        );
        assert!(matches!(
            message(link.reader.try_next_event()),
            TerminalServerMessage::Exit {
                reason: ExitReason::Failed,
                ..
            }
        ));
        assert_eq!(
            link.reader.try_next_event(),
            Some(LinkEvent::Closed { reason: None })
        );
        assert_eq!(link.reader.try_next_event(), None);
    }

    /// `auth-prompt` of capture.mjs: the bastion's one-time code; the answer starts its shell.
    #[cfg(unix)]
    #[test]
    fn the_auth_prompt_scene_asks_for_the_code_of_the_bastion_and_then_starts_its_shell() {
        let (_base, source) = source("auth-prompt");
        let mut link = source.open_terminal(connect("bastion"));
        assert_eq!(
            message(link.reader.try_next_event()),
            TerminalServerMessage::Status {
                message: "Connecting to jump@bastion.example.net:22 …".into(),
                transient: Some(true),
            }
        );
        let TerminalServerMessage::AuthPrompt(prompt) = message(link.reader.try_next_event())
        else {
            panic!("expected the prompt");
        };
        assert_eq!(prompt.name.as_deref(), Some("Two-factor authentication"));
        assert_eq!(
            prompt.instructions.as_deref(),
            Some("This host requires a one-time code.")
        );
        assert_eq!(prompt.host.as_deref(), Some("bastion"));
        assert_eq!(
            prompt.prompts,
            [AuthPromptField {
                prompt: "Verification code: ".into(),
                echo: false
            }]
        );
        block_on(async {
            link.writer
                .send(LinkInput::message(TerminalClientMessage::Resize {
                    cols: 90,
                    rows: 20,
                }))
                .await;
            link.writer
                .send(LinkInput::message(TerminalClientMessage::AuthResponse(
                    muxus_core::protocol::AuthPromptResponse {
                        answers: vec!["123456".into()],
                        ..Default::default()
                    },
                )))
                .await;
            assert!(matches!(
                message(link.reader.next_event().await),
                TerminalServerMessage::Ready { .. }
            ));
            // The shell is the session now: what the window sends reaches it.
            assert!(link.writer.send(LinkInput::Close).await);
        });
        // The other hosts of the scene do not ask.
        let mut plain = source.open_terminal(connect("web-01"));
        assert!(matches!(
            message(plain.reader.try_next_event()),
            TerminalServerMessage::Ready { .. }
        ));
        block_on(plain.writer.send(LinkInput::Close));
    }
}
