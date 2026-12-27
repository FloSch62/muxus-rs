//! Port of `tests/unit/server/pty-manager.test.ts`, plus live sessions on a
//! real pseudo-terminal in a scratch home directory.

use std::collections::HashMap;
use std::path::Path;
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use muxus_core::stream::{TerminalSize, TransportChannels, TransportEvent, TransportInput};
#[cfg(unix)]
use muxus_local::pty::spawn_local_pty;
use muxus_local::pty::{
    EndedTerminal, LocalEnvironment, local_pty_args, local_shell_prompt_ready, local_startup_input,
    plan_local_pty, pty_environment, pty_start_failure, with_rex_app_cli,
};
use muxus_local::shell_integration::write_integration_files;
use muxus_local::{LocalProfile, Platform};

#[test]
fn keeps_shell_integration_arguments_and_appends_configured_arguments() {
    let profile = LocalProfile {
        shell: Some("wsl.exe".into()),
        args: Some(vec!["-d".into(), "Ubuntu".into()]),
        ..LocalProfile::default()
    };
    assert_eq!(
        local_pty_args(&profile, &["--integration".to_string()], &[]),
        vec!["--integration", "-d", "Ubuntu"]
    );
}

fn environment_of(pairs: &[(&str, &str)], platform: Platform) -> LocalEnvironment {
    LocalEnvironment {
        vars: pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect(),
        integration_root: None,
        platform,
        system_locale: None,
    }
}

#[test]
fn advertises_graphics_and_links_without_inheriting_the_launching_terminal_identity() {
    let env = pty_environment(&environment_of(
        &[
            ("TERM", "screen"),
            ("TERM_PROGRAM", "rex"),
            ("TERM_PROGRAM_VERSION", "1"),
            ("KITTY_WINDOW_ID", "123"),
        ],
        Platform::Linux,
    ));
    assert_eq!(env["TERM"], "xterm-256color");
    assert_eq!(env["TERM_PROGRAM"], "muxus-kitty");
    assert_eq!(env["COLORTERM"], "truecolor");
    assert_eq!(env["PI_IMAGE_PROTOCOL"], "kitty");
    assert_eq!(env["PI_HYPERLINKS"], "1");
    assert!(!env.contains_key("TERM_PROGRAM_VERSION"));
    assert!(!env.contains_key("KITTY_WINDOW_ID"));
}

#[test]
fn keeps_explicit_capability_overrides_for_local_shells() {
    let env = pty_environment(&environment_of(
        &[
            ("PI_IMAGE_PROTOCOL", "none"),
            ("PI_HYPERLINKS", "0"),
            ("COLORTERM", "24bit"),
        ],
        Platform::Linux,
    ));
    assert_eq!(env["PI_IMAGE_PROTOCOL"], "none");
    assert_eq!(env["PI_HYPERLINKS"], "0");
    assert_eq!(env["COLORTERM"], "24bit");
}

#[test]
fn puts_the_macos_rex_apps_rex_on_a_local_shells_path_after_the_rest() {
    let dir = "/Users/alice/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS";
    let rex = format!("{dir}/rex");
    let installed = |file: &str| file == rex;
    let path = |path: Option<&str>, platform: Platform, exists: &dyn Fn(&str) -> bool| {
        let env: HashMap<String, String> = path
            .map(|path| ("PATH".to_string(), path.to_string()))
            .into_iter()
            .collect();
        with_rex_app_cli(env, platform, "/Users/alice", exists).remove("PATH")
    };
    assert_eq!(
        path(Some("/usr/bin:/bin"), Platform::MacOs, &installed),
        Some(format!("/usr/bin:/bin:{dir}"))
    );
    assert_eq!(
        path(Some(":/bin::/usr/bin:"), Platform::MacOs, &installed),
        Some(format!(":/bin::/usr/bin::{dir}"))
    );
    assert_eq!(
        path(None, Platform::MacOs, &installed),
        Some(dir.to_string())
    );
    assert_eq!(
        path(Some(&format!("/bin:{dir}")), Platform::MacOs, &installed),
        Some(format!("/bin:{dir}"))
    );
    assert_eq!(
        path(Some("/bin"), Platform::MacOs, &|_| false),
        Some("/bin".to_string())
    );
    assert_eq!(
        path(Some("/bin"), Platform::Linux, &installed),
        Some("/bin".to_string())
    );
}

#[test]
fn puts_the_integration_arguments_a_shell_must_read_last_after_the_configured_ones() {
    let last = ["-NoExit", "-Command", "report"].map(String::from);
    let profile = LocalProfile {
        shell: Some("pwsh.exe".into()),
        args: Some(vec!["-NoLogo".into()]),
        ..LocalProfile::default()
    };
    assert_eq!(
        local_pty_args(&profile, &[], &last),
        vec!["-NoLogo", "-NoExit", "-Command", "report"]
    );
    let bare = LocalProfile {
        shell: Some("pwsh.exe".into()),
        ..LocalProfile::default()
    };
    assert_eq!(
        local_pty_args(&bare, &[], &last),
        vec!["-NoExit", "-Command", "report"]
    );
}

const CMD: &str = r"C:\Windows\System32\cmd.exe";

fn ended<'a>(pid: u32, exit_code: i64, shell: &'a str, cwd: Option<&'a str>) -> EndedTerminal<'a> {
    EndedTerminal {
        pid,
        exit_code,
        shell,
        cwd,
    }
}

#[test]
fn says_nothing_of_a_terminal_that_ran_whatever_its_status() {
    assert_eq!(
        pty_start_failure(&ended(4321, 0, CMD, None), Platform::Windows),
        None
    );
    assert_eq!(
        pty_start_failure(&ended(4321, 267, CMD, Some(r"C:\gone")), Platform::Windows),
        None
    );
}

#[test]
fn names_the_working_folder_windows_would_not_start_it_in() {
    assert_eq!(
        pty_start_failure(&ended(0, 267, CMD, Some(r" C:\gone ")), Platform::Windows).as_deref(),
        Some(r"The folder “C:\gone” does not exist.")
    );
}

#[test]
fn names_the_shell_and_windows_error_for_any_other_failed_start() {
    assert_eq!(
        pty_start_failure(&ended(0, 5, CMD, None), Platform::Windows),
        Some(format!("“{CMD}” could not be started (Windows error 5)."))
    );
    assert_eq!(
        pty_start_failure(&ended(0, 267, CMD, None), Platform::Windows),
        Some(format!("“{CMD}” could not be started (Windows error 267)."))
    );
    // The library gave up waiting, with no error of Windows' to pass on.
    assert_eq!(
        pty_start_failure(&ended(0, -1, CMD, None), Platform::Windows),
        Some(format!("“{CMD}” could not be started."))
    );
}

#[test]
fn is_a_windows_matter_elsewhere_a_start_that_fails_says_why_itself() {
    assert_eq!(
        pty_start_failure(&ended(0, 1, "/bin/zsh", None), Platform::Linux),
        None
    );
    assert_eq!(
        pty_start_failure(&ended(0, 1, "/bin/zsh", None), Platform::MacOs),
        None
    );
}

#[test]
fn turns_multiline_startup_commands_into_pty_enter_presses() {
    assert_eq!(
        local_startup_input(Some("  cd project\nnpm run dev  ")).as_deref(),
        Some("cd project\rnpm run dev\r")
    );
    assert_eq!(
        local_startup_input(Some("a\r\nb")).as_deref(),
        Some("a\rb\r")
    );
    assert_eq!(local_startup_input(Some("  ")), None);
    assert_eq!(local_startup_input(None), None);
}

#[test]
fn waits_for_an_integrated_or_visible_interactive_prompt() {
    assert!(!local_shell_prompt_ready("Loading profile...\r\n"));
    assert!(!local_shell_prompt_ready("Password: "));
    assert!(local_shell_prompt_ready("\x1b]133;A\x07"));
    assert!(local_shell_prompt_ready("\x1b]633;A;Prompt\x1b\\"));
    assert!(local_shell_prompt_ready("\x1b[32muser@host\x1b[0m $ "));
    assert!(local_shell_prompt_ready("PS C:\\work> "));
}

/// A scratch home with no ZDOTDIR: this machine may export one pointing at the
/// real home, and a shell started from it would read the real rc files.
fn scratch_environment(home: &Path) -> LocalEnvironment {
    let mut vars: HashMap<String, String> = HashMap::new();
    for key in ["PATH", "LANG", "USER", "LOGNAME"] {
        if let Ok(value) = std::env::var(key) {
            vars.insert(key.into(), value);
        }
    }
    vars.insert("HOME".into(), home.to_string_lossy().into_owned());
    vars.insert("USERPROFILE".into(), home.to_string_lossy().into_owned());
    vars.insert(
        "XDG_CACHE_HOME".into(),
        home.join(".cache").to_string_lossy().into_owned(),
    );
    vars.insert(
        "XDG_CONFIG_HOME".into(),
        home.join(".config").to_string_lossy().into_owned(),
    );
    vars.insert("TERM_PROGRAM".into(), "host-terminal".into());
    vars.insert("KITTY_WINDOW_ID".into(), "7".into());
    let root = home.join(".cache/muxus/shell-integration");
    write_integration_files(&root).expect("write shims");
    LocalEnvironment {
        vars,
        integration_root: Some(root),
        platform: Platform::current(),
        system_locale: None,
    }
}

#[test]
fn plans_the_environment_of_a_local_shell() {
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    // zsh's integration, as on Linux: Windows integrates cmd only.
    environment.platform = Platform::Linux;
    environment
        .vars
        .insert("ZDOTDIR".into(), "/home/u/.config/zsh".into());
    let plan = plan_local_pty(
        &LocalProfile {
            shell: Some("/bin/zsh".into()),
            ..LocalProfile::default()
        },
        &environment,
        None,
    );
    assert_eq!(plan.program, "/bin/zsh");
    assert_eq!(plan.cwd, home.path());
    assert_eq!(plan.env["TERM"], "xterm-256color");
    assert_eq!(plan.env["COLORTERM"], "truecolor");
    assert_eq!(plan.env["TERM_PROGRAM"], "muxus-kitty");
    assert_eq!(plan.env["PI_IMAGE_PROTOCOL"], "kitty");
    assert_eq!(plan.env["PI_HYPERLINKS"], "1");
    assert!(!plan.env.contains_key("KITTY_WINDOW_ID"));
    assert_eq!(plan.env["MUXUS_USER_ZDOTDIR"], "/home/u/.config/zsh");
    assert!(Path::new(&plan.env["ZDOTDIR"]).ends_with("shell-integration/zsh"));
}

/// Windows keeps variable names as they were set (`ComSpec`) and matches them in any case.
#[test]
fn plans_cmd_on_windows_from_variables_in_windows_casing() {
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment.platform = Platform::Windows;
    environment
        .vars
        .insert("ComSpec".into(), r"C:\Windows\system32\cmd.exe".into());
    environment.vars.insert("Prompt".into(), "$S$P$G".into());
    let plan = plan_local_pty(&LocalProfile::default(), &environment, None);
    assert_eq!(plan.program, r"C:\Windows\system32\cmd.exe");
    let prompts: Vec<_> = plan
        .env
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case("PROMPT"))
        .collect();
    assert_eq!(
        prompts,
        [(
            &"PROMPT".to_string(),
            &r"$E]133;P;CwdRaw=$P$E\$S$P$G".to_string()
        )]
    );
}

/// PowerShell reads its folder report as a startup command, after the profile's own arguments.
#[test]
fn plans_powershell_on_windows_with_the_folder_report_last() {
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment.platform = Platform::Windows;
    let plan = plan_local_pty(
        &LocalProfile {
            shell: Some("pwsh.exe".into()),
            args: Some(vec!["-NoLogo".into()]),
            ..LocalProfile::default()
        },
        &environment,
        None,
    );
    assert_eq!(
        plan.args,
        [
            "-NoLogo",
            "-NoExit",
            "-Command",
            muxus_local::shell_integration::POWERSHELL_CWD_REPORT
        ]
    );
    // One that runs something of its own starts the way it was written.
    let plan = plan_local_pty(
        &LocalProfile {
            shell: Some("pwsh.exe".into()),
            args: Some(vec!["-File".into(), "setup.ps1".into()]),
            ..LocalProfile::default()
        },
        &environment,
        None,
    );
    assert_eq!(plan.args, ["-File", "setup.ps1"]);
}

/// A Mac started from the Finder has no locale: its shells get the system's, and one that is
/// set stays.
#[test]
fn gives_a_mac_shell_the_locale_the_app_started_without() {
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment.platform = Platform::MacOs;
    environment.system_locale = Some("de-DE".into());
    for name in ["LANG", "LC_ALL", "LC_CTYPE"] {
        environment.vars.remove(name);
    }
    let profile = LocalProfile {
        shell: Some("/bin/sh".into()),
        ..LocalProfile::default()
    };
    let plan = plan_local_pty(&profile, &environment, None);
    // Which of the two depends on the locales this computer has.
    assert!(
        plan.env.get("LANG").map(String::as_str) == Some("de_DE.UTF-8")
            || plan.env.get("LC_CTYPE").map(String::as_str) == Some("UTF-8"),
        "{:?}",
        plan.env
    );
    environment.vars.insert("LANG".into(), "C".into());
    let plan = plan_local_pty(&profile, &environment, None);
    assert_eq!(plan.env["LANG"], "C");
    assert!(!plan.env.contains_key("LC_CTYPE"));
    environment.platform = Platform::Linux;
    environment.vars.remove("LANG");
    let plan = plan_local_pty(&profile, &environment, None);
    assert!(!plan.env.contains_key("LANG") && !plan.env.contains_key("LC_CTYPE"));
}

/// A container, pod or console session runs its tool directly, without shell integration.
#[test]
fn enters_a_container_instead_of_starting_a_shell() {
    use muxus_core::environments::{ContainerRuntime, ContainerShell, EnvironmentTarget};
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment
        .vars
        .insert("ZDOTDIR".into(), "/home/u/.config/zsh".into());
    let plan = plan_local_pty(
        &LocalProfile {
            shell: Some("/bin/zsh".into()),
            environment: Some(EnvironmentTarget::Container {
                runtime: ContainerRuntime::Docker,
                container: "web".into(),
                shell: Some(ContainerShell::Sh),
            }),
            ..LocalProfile::default()
        },
        &environment,
        None,
    );
    assert_eq!(plan.program, "docker");
    assert_eq!(
        plan.args,
        ["exec", "-it", "-e", "TERM=xterm-256color", "web", "sh"]
    );
    assert_eq!(plan.env["TERM"], "xterm-256color");
    assert!(!plan.env.contains_key("MUXUS_USER_ZDOTDIR"));
    assert_eq!(plan.env["ZDOTDIR"], "/home/u/.config/zsh");
}

/// A terminal in WSL: the distribution sees only what WSLENV names, and its login shell is
/// given what `WslDistributions::prepare` found for it.
#[test]
fn shares_the_terminal_and_the_shell_integration_with_a_wsl_distribution() {
    use muxus_local::wsl::distributions::WslSession;
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment.platform = Platform::Windows;
    environment.vars.insert("WslEnv".into(), "GOPATH/l".into());
    let profile = LocalProfile {
        shell: Some("wsl.exe".into()),
        args: Some(["-d", "Ubuntu", "--cd", "~"].map(String::from).to_vec()),
        ..LocalProfile::default()
    };
    let session = WslSession {
        distribution: "Ubuntu".into(),
        home: "/home/me".into(),
        cwd: "/home/me".into(),
        integration: vec![("ZDOTDIR".into(), r"C:\shims\zsh".into())],
    };
    let plan = plan_local_pty(&profile, &environment, Some(&session));
    assert_eq!(plan.program, "wsl.exe");
    assert_eq!(plan.args, ["-d", "Ubuntu", "--cd", "~"]);
    assert_eq!(
        plan.env["WSLENV"],
        "GOPATH/l:COLORTERM:TERM_PROGRAM:PI_IMAGE_PROTOCOL:PI_HYPERLINKS:ZDOTDIR/p"
    );
    assert!(!plan.env.contains_key("WslEnv"));
    assert_eq!(plan.env["ZDOTDIR"], r"C:\shims\zsh");

    // Without a word from the distribution the terminal is shared all the same.
    let plan = plan_local_pty(&profile, &environment, None);
    assert_eq!(
        plan.env["WSLENV"],
        "GOPATH/l:COLORTERM:TERM_PROGRAM:PI_IMAGE_PROTOCOL:PI_HYPERLINKS"
    );
    assert!(!plan.env.contains_key("ZDOTDIR"));

    // Another shell is given nothing of it.
    let plan = plan_local_pty(
        &LocalProfile {
            shell: Some("pwsh.exe".into()),
            ..LocalProfile::default()
        },
        &environment,
        Some(&session),
    );
    assert_eq!(plan.env["WslEnv"], "GOPATH/l");
    assert!(!plan.env.contains_key("ZDOTDIR"));
}

/// A container a WSL distribution runs is entered from inside it, with the distribution's
/// own tool, and the shell it ends up in is the container's: no integration.
#[test]
fn enters_a_container_from_inside_a_wsl_distribution() {
    use muxus_core::environments::{ContainerRuntime, ContainerShell, EnvironmentTarget};
    use muxus_local::wsl::distributions::WslSession;
    let home = tempfile::tempdir().unwrap();
    let mut environment = scratch_environment(home.path());
    environment.platform = Platform::Windows;
    let profile = LocalProfile {
        shell: Some("wsl.exe".into()),
        args: Some(["-d", "Lab"].map(String::from).to_vec()),
        environment: Some(EnvironmentTarget::Container {
            runtime: ContainerRuntime::Docker,
            container: "web".into(),
            shell: Some(ContainerShell::Sh),
        }),
        ..LocalProfile::default()
    };
    let session = WslSession {
        integration: vec![("PS0".into(), "x".into())],
        ..WslSession::default()
    };
    let plan = plan_local_pty(&profile, &environment, Some(&session));
    assert_eq!(plan.program, "wsl.exe");
    assert_eq!(
        plan.args,
        [
            "-d",
            "Lab",
            "--cd",
            "~",
            "--exec",
            "docker",
            "exec",
            "-it",
            "-e",
            "TERM=xterm-256color",
            "web",
            "sh"
        ]
    );
    assert_eq!(
        plan.env["WSLENV"],
        "COLORTERM:TERM_PROGRAM:PI_IMAGE_PROTOCOL:PI_HYPERLINKS"
    );
    assert!(!plan.env.contains_key("PS0"));

    // Off Windows a program called wsl.exe is nothing special: the tool runs here.
    environment.platform = Platform::Linux;
    let plan = plan_local_pty(&profile, &environment, None);
    assert_eq!(plan.program, "docker");
    assert!(!plan.env.contains_key("WSLENV"));
}

// The live sessions run on Unix only.
#[cfg(unix)]
struct Collected {
    output: String,
    exit: Option<TransportEvent>,
}

/// Read events until `until` matches the output or the session ends.
#[cfg(unix)]
fn collect(
    channels: &TransportChannels,
    until: impl Fn(&str) -> bool,
    timeout: Duration,
) -> Collected {
    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    let mut raw = Vec::new();
    while Instant::now() < deadline {
        match channels.events.try_recv() {
            Ok(TransportEvent::Data(data)) => {
                raw.extend_from_slice(&data);
                output = String::from_utf8_lossy(&raw).into_owned();
                if until(&output) {
                    return Collected { output, exit: None };
                }
            }
            Ok(event) => {
                return Collected {
                    output,
                    exit: Some(event),
                };
            }
            Err(async_channel::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(async_channel::TryRecvError::Closed) => break,
        }
    }
    Collected { output, exit: None }
}

#[cfg(unix)]
fn size() -> TerminalSize {
    TerminalSize {
        cols: 100,
        rows: 30,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(unix)]
#[test]
fn runs_bash_with_shell_integration_and_the_startup_command() {
    if !Path::new("/bin/bash").exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let environment = scratch_environment(home.path());
    let profile = LocalProfile {
        shell: Some("/bin/bash".into()),
        startup_command: Some("echo started-$((40+2))\nexit 3".into()),
        ..LocalProfile::default()
    };
    let pty = spawn_local_pty(&profile, size(), &environment, None).expect("spawn bash");
    assert_eq!(pty.shell, "/bin/bash");
    let first = collect(
        &pty.channels,
        |out| out.contains("started-42"),
        Duration::from_secs(10),
    );
    assert!(
        first.output.contains("\x1b]133;A\x07"),
        "prompt mark missing: {:?}",
        first.output
    );
    assert!(
        first.output.contains("started-42"),
        "startup command did not run: {:?}",
        first.output
    );
    let rest = collect(&pty.channels, |_| false, Duration::from_secs(10));
    assert_eq!(
        rest.exit,
        Some(TransportEvent::Exit {
            code: Some(3),
            signal: None
        })
    );
}

#[cfg(unix)]
#[test]
fn reports_failed_commands_and_cwd_from_zsh() {
    if !Path::new("/bin/zsh").exists() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let environment = scratch_environment(home.path());
    let pty = spawn_local_pty(
        &LocalProfile {
            shell: Some("/bin/zsh".into()),
            ..LocalProfile::default()
        },
        size(),
        &environment,
        None,
    )
    .expect("spawn zsh");
    let ready = collect(
        &pty.channels,
        |out| out.contains("\x1b]133;A\x07"),
        Duration::from_secs(10),
    );
    assert!(
        ready.output.contains("\x1b]133;A\x07"),
        "no prompt mark: {:?}",
        ready.output
    );
    // zsh reports the resolved directory: macOS keeps temp folders behind a symlink (/var is
    // /private/var).
    let cwd = home.path().canonicalize().unwrap();
    let cwd_report = format!("\x1b]133;P;Cwd={}\x07", cwd.display());
    assert!(
        ready.output.contains(&cwd_report),
        "no cwd report: {:?}",
        ready.output
    );

    pty.channels
        .input
        .send_blocking(TransportInput::Data(b"false\r".to_vec()))
        .unwrap();
    let failed = collect(
        &pty.channels,
        |out| out.contains("\x1b]133;D;1\x07"),
        Duration::from_secs(10),
    );
    assert!(
        failed.output.contains("\x1b]133;C\x07"),
        "no preexec mark: {:?}",
        failed.output
    );
    assert!(
        failed.output.contains("\x1b]133;D;1\x07"),
        "no failure mark: {:?}",
        failed.output
    );

    pty.channels
        .input
        .send_blocking(TransportInput::Resize(TerminalSize {
            cols: 120,
            rows: 40,
            ..size()
        }))
        .unwrap();
    pty.channels
        .input
        .send_blocking(TransportInput::Data(
            b"echo $COLUMNS-$TERM_PROGRAM\r".to_vec(),
        ))
        .unwrap();
    let resized = collect(
        &pty.channels,
        |out| out.contains("120-muxus-kitty"),
        Duration::from_secs(10),
    );
    assert!(
        resized.output.contains("120-muxus-kitty"),
        "resize not seen: {:?}",
        resized.output
    );

    // Closing from the terminal side hangs the shell up and ends the stream.
    pty.channels
        .input
        .send_blocking(TransportInput::Close)
        .unwrap();
    let closed = collect(&pty.channels, |_| false, Duration::from_secs(5));
    assert_eq!(closed.exit, None);
    assert!(pty.channels.events.is_closed());
}

/// Closing a terminal whose shell has gone ends the stream without signalling anything: the
/// shell's process id may be another program's by then.
#[cfg(unix)]
#[test]
fn closes_a_terminal_whose_shell_has_already_exited() {
    let home = tempfile::tempdir().unwrap();
    let environment = scratch_environment(home.path());
    let pty = spawn_local_pty(
        &LocalProfile {
            shell: Some("/bin/sh".into()),
            args: Some(vec!["-c".into(), "printf done; exit 7".into()]),
            ..LocalProfile::default()
        },
        size(),
        &environment,
        None,
    )
    .expect("spawn sh");
    let ended = collect(&pty.channels, |_| false, Duration::from_secs(10));
    assert!(ended.output.contains("done"), "{:?}", ended.output);
    assert_eq!(
        ended.exit,
        Some(TransportEvent::Exit {
            code: Some(7),
            signal: None
        })
    );
    pty.channels
        .input
        .send_blocking(TransportInput::Close)
        .unwrap();
    let closed = collect(&pty.channels, |_| false, Duration::from_secs(5));
    assert_eq!(closed.exit, None);
    assert!(pty.channels.events.is_closed());
}
