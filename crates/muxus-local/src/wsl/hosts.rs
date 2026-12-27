//! A WSL distribution as a host of its own (`server/src/local/wsl-hosts.ts`): its tools, its
//! Rex server and its tmux are reached through `wsl.exe`, which runs one program in it and
//! carries that program's input and output. Nothing is installed in it.
//!
//! What is here names a distribution and writes the command lines and scripts; whoever runs
//! them (the probes, Rex and tmux of the session backend) starts `wsl.exe` with them.

use muxus_core::platform::Platform;
use muxus_core::wsl::wsl_launch;

/// A distribution to run programs in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WslTarget {
    pub distribution: String,
    /// The Linux user to act as; `None` for the distribution's default user.
    pub user: Option<String>,
}

impl WslTarget {
    /// A distribution, entered as its default user.
    pub fn new(distribution: impl Into<String>) -> Self {
        Self {
            distribution: distribution.into(),
            user: None,
        }
    }
}

/// What a profile says of the distribution it enters ([`wsl_target_of`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslTargetNamed {
    /// `None` for the default distribution: the profile does not say which that is.
    pub distribution: Option<String>,
    pub user: Option<String>,
}

/// Names a distribution's connection, as an SSH connection's id names that.
pub fn wsl_host_key(target: &WslTarget) -> String {
    let distribution = target.distribution.to_lowercase();
    match target.user.as_deref().filter(|user| !user.is_empty()) {
        Some(user) => format!("wsl:{distribution}:{user}"),
        None => format!("wsl:{distribution}"),
    }
}

/// The distribution a local profile's kept session or workload is in, as far as the profile
/// says: `None` for one that is not a WSL launch, and without a name for the default
/// distribution.
pub fn wsl_target_of<S: AsRef<str>>(shell: Option<&str>, args: &[S]) -> Option<WslTargetNamed> {
    let launch = wsl_launch(shell, args)?;
    let user = launch
        .options
        .iter()
        .position(|option| option == "-u" || option == "--user")
        .and_then(|at| launch.options.get(at + 1))
        .filter(|user| !user.is_empty())
        .cloned();
    Some(WslTargetNamed {
        distribution: launch.distribution.filter(|name| !name.is_empty()),
        user,
    })
}

/// The `wsl.exe` arguments that run one program in a distribution. It starts in the user's
/// home folder: the folder Muxus itself runs in means nothing there, and is where a new
/// session's shell would otherwise open.
pub fn wsl_exec_args<S: AsRef<str>>(target: &WslTarget, argv: &[S]) -> Vec<String> {
    let mut args = vec!["-d".to_string(), target.distribution.clone()];
    if let Some(user) = target.user.as_deref().filter(|user| !user.is_empty()) {
        args.extend(["-u".to_string(), user.to_string()]);
    }
    args.extend(["--cd", "~", "--exec"].map(str::to_string));
    args.extend(argv.iter().map(|argument| argument.as_ref().to_string()));
    args
}

/// The ways to carry a stream to a Unix socket, by the tool each takes
/// (`WSL_SOCKET_RELAYS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WslSocketRelay {
    Socat,
    /// Rex's own bridge, there wherever a Rex server is.
    Rex,
    Python3,
    Perl,
}

impl WslSocketRelay {
    /// Every way, in the order they are tried.
    pub const ALL: [Self; 4] = [Self::Socat, Self::Rex, Self::Python3, Self::Perl];

    /// The command that carries the stream. The socket is its first parameter.
    pub const fn command(self) -> &'static str {
        match self {
            Self::Socat => SOCAT_RELAY,
            Self::Rex => REX_RELAY,
            Self::Python3 => PYTHON_RELAY,
            Self::Perl => PERL_RELAY,
        }
    }

    /// The command that says whether the distribution has the tool.
    const fn check(self) -> &'static str {
        match self {
            Self::Socat => SOCAT_CHECK,
            Self::Rex => REX_CHECK,
            Self::Python3 => PYTHON_CHECK,
            Self::Perl => PERL_CHECK,
        }
    }
}

const SOCAT_RELAY: &str = r#"exec socat - "UNIX-CONNECT:$1""#;
const REX_RELAY: &str = r#"exec rex --autostart=false __internal dial-stdio"#;
const PYTHON_RELAY: &str = r#"exec python3 -c 'exec("import os,sys,socket,threading\ns=socket.socket(socket.AF_UNIX)\ns.connect(sys.argv[1])\ndef up():\n while 1:\n  d=os.read(0,65536)\n  if not d: break\n  s.sendall(d)\n s.shutdown(1)\nthreading.Thread(target=up,daemon=True).start()\nwhile 1:\n d=s.recv(65536)\n if not d: break\n while d: d=d[os.write(1,d):]\n")' "$1""#;
const PERL_RELAY: &str = r#"exec perl -MIO::Socket::UNIX -MIO::Select -e '$s=IO::Socket::UNIX->new(Peer=>$ARGV[0]) or exit 1; binmode STDIN; binmode STDOUT; $r=IO::Select->new(\*STDIN,$s); W: while(1){ for $h ($r->can_read){ $n=sysread($h,$b,65536); last W unless $n; $o=$h==$s?\*STDOUT:$s; $w=0; while($w<$n){ $k=syswrite($o,$b,$n-$w,$w); last W unless defined $k; $w+=$k } } }' "$1""#;

const SOCAT_CHECK: &str = r#"command -v socat >/dev/null 2>&1"#;
const REX_CHECK: &str = r#"rex --autostart=false __internal dial-stdio --help >/dev/null 2>&1"#;
const PYTHON_CHECK: &str = r#"command -v python3 >/dev/null 2>&1"#;
const PERL_CHECK: &str = r#"perl -MIO::Socket::UNIX -MIO::Select -e 1 >/dev/null 2>&1"#;

const NO_RELAY: &str = r#"echo "nothing in this distribution can reach a Unix socket: install socat, python3 or perl" >&2; exit 127"#;

/// The script that carries a stream to a Unix socket with the first tool of `relays` the
/// distribution has. `sh` takes it as one argument, so it is one line. The socket is its
/// first parameter. `tool_path` is the line of `sh` that says where a host's tools are looked
/// for beyond its PATH (`HOST_TOOL_PATH`).
pub fn wsl_relay_script(tool_path: &str, relays: &[WslSocketRelay]) -> String {
    let mut lines = vec![format!("{tool_path}; export PATH")];
    lines.extend(
        relays
            .iter()
            .map(|relay| format!("if {}; then {}; fi", relay.check(), relay.command())),
    );
    lines.push(NO_RELAY.to_string());
    lines.join("; ")
}

/// The command that enters a container, pod or console. One that a WSL distribution runs is
/// entered from inside it: the profile names the distribution the way a shell profile does,
/// and the tool is the distribution's own.
pub fn wsl_environment_argv<S: AsRef<str>>(
    shell: Option<&str>,
    args: &[S],
    argv: Vec<String>,
    platform: Platform,
) -> Vec<String> {
    let launch = match platform {
        Platform::Windows => wsl_launch(shell, args),
        _ => None,
    };
    let Some(launch) = launch else {
        return argv;
    };
    let mut entered = vec![shell.unwrap_or_default().trim().to_string()];
    let names_folder = launch.options.iter().any(|option| option == "--cd");
    entered.extend(launch.options);
    if !names_folder {
        entered.extend(["--cd", "~"].map(str::to_string));
    }
    entered.push("--exec".to_string());
    entered.extend(argv);
    entered
}
