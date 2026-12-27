//! The programs WSL is asked with (`wsl::system`), run here with `sh` in the place of
//! `wsl.exe`: what a command printed and how it ended, what is given up on, and the two ways
//! a distribution is kept running.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use muxus_local::wsl::distributions::{WslCommandOptions, WslKeeper, WslWatchLaunch};
use muxus_local::wsl::system::{hold_with, run_command, watch_with};

fn sh(
    script: &str,
    options: WslCommandOptions,
) -> muxus_local::wsl::distributions::WslCommandResult {
    run_command("sh", &["-c".to_string(), script.to_string()], options)
}

#[test]
fn gives_back_what_a_command_printed_and_how_it_ended() {
    let result = sh(
        "printf out; printf err >&2; exit 3",
        WslCommandOptions::default(),
    );
    assert_eq!(result.code, Some(3));
    assert_eq!(result.stdout, "out");
    assert_eq!(result.stderr, "err");
}

#[test]
fn writes_the_input_and_adds_to_the_environment() {
    let result = run_command(
        "sh",
        &["-s".to_string()],
        WslCommandOptions {
            input: "printf '%s|%s' \"$MUXUS_SHIM\" \"$WSL_UTF8\"\n".into(),
            env: vec![("MUXUS_SHIM".into(), "/shims/zsh".into())],
            timeout: None,
        },
    );
    assert_eq!(result.code, Some(0));
    assert_eq!(result.stdout, "/shims/zsh|1");
    // This process's own environment is handed on as well.
    let result = sh("printf '%s' \"$PATH\"", WslCommandOptions::default());
    assert_eq!(result.stdout, std::env::var("PATH").expect("PATH"));
}

#[test]
fn reads_utf16_as_an_older_wsl_exe_writes_it() {
    let result = sh(
        "printf 'U\\000b\\000u\\000n\\000t\\000u\\000\\r\\000\\n\\000'",
        WslCommandOptions::default(),
    );
    assert_eq!(result.stdout, "Ubuntu\r\n");
}

#[test]
fn gives_up_on_a_command_that_takes_too_long_and_keeps_what_it_said() {
    let started = Instant::now();
    let result = sh(
        "printf 'Wsl/Service/E_FAIL' >&2; sleep 30",
        WslCommandOptions {
            timeout: Some(Duration::from_millis(300)),
            ..WslCommandOptions::default()
        },
    );
    assert_eq!(result.code, None);
    assert_eq!(result.stderr, "Wsl/Service/E_FAIL");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn gives_up_on_a_command_that_prints_too_much() {
    let result = sh(
        "head -c 200000 /dev/zero | tr '\\000' a; sleep 30",
        WslCommandOptions::default(),
    );
    assert_eq!(result.code, None);
    assert_eq!(result.stdout.len(), 64 * 1024);
}

#[test]
fn has_no_code_for_a_program_that_is_not_there() {
    let result = run_command(
        "/nowhere/wsl.exe",
        &["--list".to_string()],
        WslCommandOptions::default(),
    );
    assert_eq!(result.code, None);
    assert_eq!(result.stdout, "");
}

/// Write a script another process is about to run. A shell writes it: a file this process
/// held open for writing could still be open in a child another test forked at that
/// moment, and running it would fail with "Text file busy".
fn write_program(program: &Path, script: &str) {
    use std::io::Write;
    let mut writer = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(program)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("sh");
    writer
        .stdin
        .take()
        .expect("its input")
        .write_all(script.as_bytes())
        .expect("written");
    assert!(writer.wait().expect("sh ends").success());
}

/// A program in a folder of its own that stands for `wsl.exe`.
fn program(folder: &Path, script: &str) -> String {
    let path = folder.join("wsl.exe");
    write_program(&path, &format!("#!/bin/sh\n{script}\n"));
    path.to_string_lossy().into_owned()
}

fn ended(keeper: &dyn WslKeeper) -> mpsc::Receiver<()> {
    let (said, hears) = mpsc::channel();
    keeper.on_exit(Box::new(move || {
        let _ = said.send(());
    }));
    hears
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(
            Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn holds_a_distribution_until_it_is_released() {
    let folder = tempfile::tempdir().expect("tempdir");
    let said = folder.path().join("args");
    // What `cat` does in a distribution: it stays until its input ends.
    let wsl = program(
        folder.path(),
        &format!("printf '%s ' \"$@\" > {}; cat", said.display()),
    );
    let keeper = hold_with(&wsl, "Ubuntu");
    let ends = ended(keeper.as_ref());
    wait_for(&said);
    assert_eq!(
        fs::read_to_string(&said).expect("args"),
        "-d Ubuntu --exec cat "
    );
    assert!(ends.recv_timeout(Duration::from_millis(300)).is_err());
    keeper.release();
    ends.recv_timeout(Duration::from_secs(10)).expect("it ends");
    // Whoever asks later hears at once that it has ended.
    ended(keeper.as_ref())
        .recv_timeout(Duration::from_secs(1))
        .expect("it has ended");
}

#[test]
fn says_at_once_that_a_keeper_could_not_be_started() {
    let keeper = hold_with("/nowhere/wsl.exe", "Ubuntu");
    ended(keeper.as_ref())
        .recv_timeout(Duration::from_secs(1))
        .expect("it never started");
    keeper.release();
}

#[test]
fn starts_a_watcher_as_its_launch_says_and_hears_it_leave() {
    let folder = tempfile::tempdir().expect("tempdir");
    let said = folder.path().join("said");
    let wsl = program(
        folder.path(),
        &format!(
            "printf '%s|%s|%s' \"$1\" \"$MUXUS_WSL_WATCH\" \"${{HOME-unset}}\" > {}",
            said.display()
        ),
    );
    let watcher = watch_with(&WslWatchLaunch {
        file: wsl,
        args: vec!["-d".into()],
        verbatim: false,
        env: Some(
            [
                ("MUXUS_WSL_WATCH".to_string(), "true".to_string()),
                ("PATH".to_string(), std::env::var("PATH").expect("PATH")),
            ]
            .into(),
        ),
    });
    ended(watcher.as_ref())
        .recv_timeout(Duration::from_secs(10))
        .expect("it leaves");
    // The environment of the launch is the whole of it.
    assert_eq!(fs::read_to_string(&said).expect("said"), "-d|true|unset");
}

#[test]
fn stops_a_watcher_that_is_released() {
    let watcher = watch_with(&WslWatchLaunch {
        file: "sleep".into(),
        args: vec!["30".into()],
        verbatim: false,
        env: None,
    });
    let ends = ended(watcher.as_ref());
    assert!(ends.recv_timeout(Duration::from_millis(300)).is_err());
    watcher.release();
    ends.recv_timeout(Duration::from_secs(10)).expect("it ends");
}

#[test]
fn says_at_once_that_a_watcher_could_not_be_started() {
    let watcher = watch_with(&WslWatchLaunch {
        file: "/nowhere/cmd.exe".into(),
        args: Vec::new(),
        verbatim: true,
        env: None,
    });
    ended(watcher.as_ref())
        .recv_timeout(Duration::from_secs(1))
        .expect("it never started");
    watcher.release();
}
