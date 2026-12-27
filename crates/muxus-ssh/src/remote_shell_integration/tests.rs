//! Port of tests/unit/server/remote-shell-integration.test.ts and the remote part of
//! shell-integration.test.ts.

use std::sync::Mutex;

use super::*;

/// What every integrated shell's command starts with when no last login was read.
fn messages() -> String {
    login_messages_command(None)
}

#[derive(Default)]
struct Stub {
    probe_output: Option<String>,
    /// The probe fails with this instead of answering.
    probe_error: Option<String>,
    complete: bool,
    lose_transport_on_probe: bool,
    lose_transport_on_shell: bool,
    shell_error: Option<String>,
    /// The wait for the probe runs out, with whatever `probe_output` holds by then.
    probe_times_out: bool,
    /// How long each probe was given.
    waits: Mutex<Vec<Duration>>,
    env: Option<BTreeMap<String, String>>,
    /// The host's /var/log/lastlog.
    lastlog: Option<Vec<u8>>,
    log: Mutex<Vec<String>>,
    commands: Mutex<Vec<String>>,
    writes: Mutex<Vec<(String, String)>>,
    lost: Mutex<Option<Option<String>>>,
}

impl Stub {
    fn log(&self, entry: &str) {
        self.log.lock().unwrap().push(entry.to_string());
    }
}

struct StubSftp<'a>(&'a Stub);

impl RemoteShellSftp for StubSftp<'_> {
    async fn read_records(
        &self,
        path: &str,
        first: (u64, u32),
        second: (u64, u32),
    ) -> Result<RecordsRead, String> {
        self.0.log("read-last-login");
        let file = self
            .0
            .lastlog
            .as_ref()
            .filter(|_| path == "/var/log/lastlog")
            .ok_or("No such file")?;
        let read = |(offset, length): (u64, u32)| {
            let start = offset as usize;
            (start < file.len())
                .then(|| file[start..(start + length as usize).min(file.len())].to_vec())
        };
        Ok(RecordsRead {
            size: Some(file.len() as u64),
            records: [read(first), read(second)],
        })
    }
    async fn stat(&self, path: &str) -> Result<RemoteFileKind, String> {
        self.0.log("stat");
        if path.ends_with("/.complete") {
            return if self.0.complete {
                Ok(RemoteFileKind::File)
            } else {
                Err("not found".into())
            };
        }
        Ok(RemoteFileKind::Directory)
    }
    async fn mkdir(&self, _path: &str, _mode: u32) -> Result<(), String> {
        self.0.log("mkdir");
        Ok(())
    }
    async fn write_file(&self, path: &str, content: &str, _mode: u32) -> Result<(), String> {
        self.0
            .writes
            .lock()
            .unwrap()
            .push((path.to_string(), content.to_string()));
        Ok(())
    }
}

impl<'s> RemoteShellHost for &'s Stub {
    type Channel = &'static str;
    type Sftp = StubSftp<'s>;

    fn env(&self) -> Option<&BTreeMap<String, String>> {
        self.env.as_ref()
    }
    async fn probe(&self, command: &str, wait: Duration) -> Result<ProbeAnswer, String> {
        self.waits.lock().unwrap().push(wait);
        self.commands.lock().unwrap().push(command.to_string());
        self.log("probe-start");
        if self.lose_transport_on_probe {
            *self.lost.lock().unwrap() = Some(Some("remote protocol disconnect".into()));
        }
        self.log("probe-finish");
        if let Some(error) = &self.probe_error {
            return Err(error.clone());
        }
        Ok(ProbeAnswer {
            output: self.probe_output.clone().unwrap_or_default(),
            timed_out: self.probe_times_out,
        })
    }
    async fn sftp(&self) -> Result<StubSftp<'s>, String> {
        self.log("sftp-start");
        Ok(StubSftp(self))
    }
    async fn open_exec(&self, command: &str) -> Result<&'static str, String> {
        self.log("exec");
        self.commands.lock().unwrap().push(command.to_string());
        Ok("terminal")
    }
    async fn open_shell(&self) -> Result<&'static str, String> {
        self.log("shell");
        if self.lose_transport_on_shell {
            *self.lost.lock().unwrap() = Some(None);
        }
        match &self.shell_error {
            Some(error) => Err(error.clone()),
            None => Ok("plain"),
        }
    }
    fn transport_lost(&self) -> Option<Option<String>> {
        self.lost.lock().unwrap().clone()
    }
}

fn is_hash_dir(segment: &str) -> bool {
    segment.len() == 12
        && segment
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[test]
fn the_content_hash_matches_the_typescript_build() {
    assert_eq!(
        integration_version(),
        scripts::TYPESCRIPT_INTEGRATION_VERSION
    );
    assert!(is_hash_dir(&integration_version()));
}

#[tokio::test]
async fn probes_installs_and_opens_an_integrated_remote_shell() {
    let stub = Stub {
        probe_output: Some(
            "__MUXUS_SHELL__=/usr/bin/zsh\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/home/u\n".into(),
        ),
        ..Stub::default()
    };
    let result = open_remote_shell(&&stub, None, None).await.unwrap();
    assert_eq!(result, "terminal");
    assert_eq!(
        stub.log.lock().unwrap()[..3],
        ["probe-start", "probe-finish", "sftp-start"]
    );
    let commands = stub.commands.lock().unwrap().clone();
    assert!(
        commands[0]
            .contains("\"${SHELL-}\" \"${ZDOTDIR-}\" \"${HOME-}\" \"${UID-}\" \"${MACHTYPE-}\"")
    );
    assert!(!commands[0].contains("\\${SHELL-}"));
    let version = integration_version();
    assert!(commands[1].contains(&format!(
        "export ZDOTDIR='/home/u/.cache/muxus/shell-integration/{version}/zsh'"
    )));
    let writes: Vec<String> = stub
        .writes
        .lock()
        .unwrap()
        .iter()
        .map(|(p, _)| p.clone())
        .collect();
    assert_eq!(writes.len(), 4);
    assert!(writes[0].ends_with(&format!("/shell-integration/{version}/zsh/.zshenv")));
    assert!(writes[1].ends_with(&format!("/shell-integration/{version}/zsh/.zprofile")));
    assert!(writes[2].ends_with(&format!("/shell-integration/{version}/zsh/.zshrc")));
    assert!(writes[3].ends_with(&format!("/shell-integration/{version}/.complete")));
}

#[tokio::test]
async fn reuses_a_completed_content_addressed_install_without_remote_writes() {
    let stub = Stub {
        probe_output: Some(
            "__MUXUS_SHELL__=/bin/bash\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/home/u\n".into(),
        ),
        complete: true,
        ..Stub::default()
    };
    assert_eq!(
        open_remote_shell(&&stub, None, None).await.unwrap(),
        "terminal"
    );
    let log = stub.log.lock().unwrap().clone();
    assert_eq!(log.iter().filter(|e| *e == "stat").count(), 1);
    assert!(!log.contains(&"mkdir".to_string()));
    assert!(stub.writes.lock().unwrap().is_empty());
    let commands = stub.commands.lock().unwrap().clone();
    assert!(commands[1].contains(&format!(
        "--rcfile '/home/u/.cache/muxus/shell-integration/{}/bash-init.bash'",
        integration_version()
    )));
}

#[tokio::test]
async fn does_not_request_sftp_when_the_remote_is_not_a_supported_unix_shell() {
    let stub = Stub {
        probe_output: Some("console appliance\n".into()),
        ..Stub::default()
    };
    assert_eq!(
        open_remote_shell(&&stub, None, None).await.unwrap(),
        "plain"
    );
    let log = stub.log.lock().unwrap().clone();
    assert!(!log.contains(&"sftp-start".to_string()));
    assert_eq!(log.iter().filter(|e| *e == "shell").count(), 1);
}

#[tokio::test]
async fn surfaces_a_transport_lost_during_the_optional_shell_probe() {
    let stub = Stub {
        lose_transport_on_probe: true,
        ..Stub::default()
    };
    let err = open_remote_shell(&&stub, None, None).await.unwrap_err();
    assert!(matches!(err, OpenShellError::TransportLost(_)));
}

#[tokio::test]
async fn keeps_watching_for_transport_loss_while_the_plain_fallback_opens() {
    let stub = Stub {
        lose_transport_on_shell: true,
        shell_error: Some("Not connected".into()),
        ..Stub::default()
    };
    let err = open_remote_shell(&&stub, None, None).await.unwrap_err();
    assert!(matches!(err, OpenShellError::TransportLost(_)));
}

#[tokio::test]
async fn records_nothing_for_a_server_that_printed_no_marker() {
    let stub = Stub {
        probe_output: Some("console appliance\n".into()),
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    assert_eq!(
        open_remote_shell(&&stub, None, Some(&memo)).await.unwrap(),
        "plain"
    );
    assert!(!memo.ran_command() && !memo.exec_refused());
}

#[tokio::test]
async fn records_a_server_that_ran_the_probe_even_in_a_shell_it_does_not_integrate() {
    let stub = Stub {
        probe_output: Some("__MUXUS_SHELL__=/usr/bin/fish\n__MUXUS_HOME__=/home/u\n".into()),
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    assert!(memo.ran_command() && !memo.exec_refused());
}

#[tokio::test]
async fn probes_a_transport_that_refused_exec_only_once() {
    // Nokia SR OS keeps a refused exec channel's slot until the connection closes; a probe per
    // shell would use up the few slots it allows.
    let stub = Stub {
        probe_error: Some("Unable to exec".into()),
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    assert!(!memo.ran_command() && memo.exec_refused());
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    let log = stub.log.lock().unwrap().clone();
    assert_eq!(log.iter().filter(|e| *e == "probe-start").count(), 1);
    assert_eq!(log.iter().filter(|e| *e == "shell").count(), 2);
}

#[tokio::test]
async fn keeps_probing_after_a_channel_open_failure_such_as_a_full_max_sessions() {
    let stub = Stub {
        probe_error: Some("Channel open failure: open failed".into()),
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    assert!(!memo.exec_refused());
}

#[test]
fn detects_supported_shells_among_startup_output() {
    assert_eq!(
        parse_shell_probe(
            "banner\n__MUXUS_SHELL__=/usr/bin/zsh\n__MUXUS_ZDOTDIR__=/home/u/.config/zsh\n__MUXUS_HOME__=/home/u\n"
        ),
        Some(SupportedShell {
            path: "/usr/bin/zsh".into(),
            kind: ShellKind::Zsh,
            home: "/home/u".into(),
            zdotdir: Some("/home/u/.config/zsh".into()),
            uid: None,
            machine: None,
        })
    );
    assert_eq!(
        parse_shell_probe(
            "__MUXUS_SHELL__=/bin/bash\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/home/u\n"
        ),
        Some(SupportedShell {
            path: "/bin/bash".into(),
            kind: ShellKind::Bash,
            home: "/home/u".into(),
            zdotdir: None,
            uid: None,
            machine: None,
        })
    );
}

#[test]
fn rejects_unsupported_and_missing_shells() {
    assert_eq!(
        parse_shell_probe(
            "__MUXUS_SHELL__=/usr/bin/fish\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/home/u\n"
        ),
        None
    );
    assert_eq!(
        parse_shell_probe("__MUXUS_SHELL__=/bin/bash\n__MUXUS_ZDOTDIR__=\n"),
        None
    );
    assert_eq!(parse_shell_probe(""), None);
}

fn zsh(zdotdir: Option<&str>) -> SupportedShell {
    SupportedShell {
        path: "/usr/bin/zsh".into(),
        kind: ShellKind::Zsh,
        home: "/home/u".into(),
        zdotdir: zdotdir.map(Into::into),
        uid: None,
        machine: None,
    }
}

fn bash() -> SupportedShell {
    SupportedShell {
        path: "/bin/bash".into(),
        kind: ShellKind::Bash,
        home: "/home/u".into(),
        zdotdir: None,
        uid: None,
        machine: None,
    }
}

#[test]
fn starts_zsh_through_the_cached_shim_and_preserves_a_custom_zdotdir() {
    assert_eq!(
        remote_shell_command(
            &zsh(Some("/home/o'hara/.config/zsh")),
            "/home/u/.cache/muxus",
            None,
            None,
            None
        ),
        messages()
            + "export MUXUS_USER_ZDOTDIR='/home/o'\\''hara/.config/zsh'; export ZDOTDIR='/home/u/.cache/muxus/zsh'; exec '/usr/bin/zsh' -l"
    );
}

#[test]
fn starts_interactive_bash_through_its_cached_init_file() {
    assert_eq!(
        remote_shell_command(&bash(), "/home/u/.cache/muxus", None, None, None),
        messages()
            + "exec '/bin/bash' --noprofile --rcfile '/home/u/.cache/muxus/bash-init.bash' -i"
    );
}

#[test]
fn hands_a_reconnect_directory_to_the_startup_files_as_quoted_data() {
    let cwd = "/srv/team's $(project)";
    assert_eq!(
        remote_shell_command(&bash(), "/home/u/.cache/muxus", Some(cwd), None, None),
        messages()
            + "export MUXUS_RESTORE_CWD='/srv/team'\\''s $(project)'; exec '/bin/bash' --noprofile --rcfile '/home/u/.cache/muxus/bash-init.bash' -i"
    );
    assert_eq!(
        remote_shell_command(&zsh(None), "/home/u/.cache/muxus", Some(cwd), None, None),
        messages()
            + "export MUXUS_RESTORE_CWD='/srv/team'\\''s $(project)'; unset MUXUS_USER_ZDOTDIR; export ZDOTDIR='/home/u/.cache/muxus/zsh'; exec '/usr/bin/zsh' -l"
    );
}

fn env(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

#[test]
fn exports_only_the_requested_terminal_settings_when_accept_env_drops_them() {
    let requested = env(&[
        ("COLORTERM", "truecolor"),
        ("TERM_PROGRAM", "muxus-kitty"),
        ("PI_IMAGE_PROTOCOL", "kitty"),
        ("PI_HYPERLINKS", "1"),
        ("OTHER", "private"),
    ]);
    assert_eq!(
        remote_shell_command(
            &bash(),
            "/home/u/.cache/muxus",
            Some("/srv"),
            Some(&requested),
            None
        ),
        messages()
            + "export MUXUS_RESTORE_CWD='/srv'; export COLORTERM=${COLORTERM-'truecolor'}; \
               export TERM_PROGRAM=${TERM_PROGRAM-'muxus-kitty'}; export PI_IMAGE_PROTOCOL=${PI_IMAGE_PROTOCOL-'kitty'}; \
               export PI_HYPERLINKS=${PI_HYPERLINKS-'1'}; \
               exec '/bin/bash' --noprofile --rcfile '/home/u/.cache/muxus/bash-init.bash' -i"
    );
    let own = env(&[
        ("COLORTERM", "24'bit"),
        ("TERM_PROGRAM", "bad\0value"),
        ("PI_IMAGE_PROTOCOL", "none"),
        ("PI_HYPERLINKS", "0"),
    ]);
    assert_eq!(
        remote_shell_command(&zsh(None), "/home/u/.cache/muxus", None, Some(&own), None),
        messages()
            + "export COLORTERM='24'\\''bit'; export PI_IMAGE_PROTOCOL='none'; export PI_HYPERLINKS='0'; \
               unset MUXUS_USER_ZDOTDIR; \
               export ZDOTDIR='/home/u/.cache/muxus/zsh'; exec '/usr/bin/zsh' -l"
    );
}

#[test]
fn reads_the_user_id_and_the_processor_the_last_login_is_found_with() {
    let probe = |uid: &str, machine: &str| {
        parse_shell_probe(&format!(
            "__MUXUS_SHELL__=/bin/bash\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/root\n__MUXUS_UID__={uid}\n__MUXUS_MACHINE__={machine}\n"
        ))
        .unwrap()
    };
    let root = probe("0", "arm-unknown-linux-gnueabihf");
    assert_eq!(root.home, "/root");
    assert_eq!(root.uid, Some(0));
    assert_eq!(root.machine.as_deref(), Some("arm-unknown-linux-gnueabihf"));
    let user = probe("1000", "x86_64");
    assert_eq!(
        (user.uid, user.machine.as_deref()),
        (Some(1000), Some("x86_64"))
    );
    // Neither is needed to start the shell, so a strange value only costs the line.
    let strange = probe("-1", "x86_64; reboot");
    assert_eq!((strange.uid, strange.machine), (None, None));
}

const BASH_ANSWER: &str = "__MUXUS_SHELL__=/bin/bash\n__MUXUS_ZDOTDIR__=\n__MUXUS_HOME__=/home/u\n__MUXUS_UID__=\n__MUXUS_MACHINE__=\n";

#[tokio::test]
async fn further_shells_on_a_connection_go_by_the_first_answer_to_the_probe() {
    let stub = Stub {
        probe_output: Some(BASH_ANSWER.into()),
        complete: true,
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    open_remote_shell(&&stub, Some("/srv"), Some(&memo))
        .await
        .unwrap();
    assert_eq!(stub.waits.lock().unwrap().len(), 1);
    let commands = stub.commands.lock().unwrap().clone();
    assert_eq!(commands.len(), 3);
    assert_eq!(
        commands[2],
        commands[1].replace(
            &messages(),
            &format!("{}export MUXUS_RESTORE_CWD='/srv'; ", messages())
        )
    );
    assert!(stub.writes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn further_shells_stay_plain_without_another_probe_where_muxus_does_not_integrate_the_shell()
{
    let stub = Stub {
        probe_output: Some(BASH_ANSWER.replace("/bin/bash", "/usr/bin/fish")),
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    for _ in 0..2 {
        assert_eq!(
            open_remote_shell(&&stub, None, Some(&memo)).await.unwrap(),
            "plain"
        );
    }
    assert_eq!(stub.waits.lock().unwrap().len(), 1);
    let log = stub.log.lock().unwrap().clone();
    assert_eq!(log.iter().filter(|entry| *entry == "shell").count(), 2);
    assert!(!log.contains(&"sftp-start".to_string()));
}

#[tokio::test]
async fn probes_again_after_an_answer_that_was_cut_short() {
    // Without the probe's last line something of the answer may be missing.
    let stub = Stub {
        probe_output: Some("__MUXUS_SHELL__=/bin/bash\n__MUXUS_HOME__=/home/u\n".into()),
        complete: true,
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    assert_eq!(stub.waits.lock().unwrap().len(), 2);
    assert_eq!(memo.shell(), None);
}

#[tokio::test]
async fn reads_the_last_login_before_the_terminal_session_takes_its_place() {
    // One record with a 32-bit time, for the user with id 1: 17 December 2026, 22:24:10 UTC.
    let mut lastlog = vec![0u8; 2 * 292];
    lastlog[292..296].copy_from_slice(&1_797_546_250u32.to_le_bytes());
    lastlog[296..301].copy_from_slice(b"pts/0");
    lastlog[328..341].copy_from_slice(b"192.168.2.144");
    let stub = Stub {
        probe_output: Some(
            BASH_ANSWER
                .replace("__MUXUS_UID__=", "__MUXUS_UID__=1")
                .replace(
                    "__MUXUS_MACHINE__=",
                    "__MUXUS_MACHINE__=x86_64-pc-linux-gnu",
                ),
        ),
        complete: true,
        lastlog: Some(lastlog),
        ..Stub::default()
    };
    open_remote_shell(&&stub, None, None).await.unwrap();
    let log = stub.log.lock().unwrap().clone();
    let position = |entry: &str| log.iter().position(|e| e == entry).unwrap();
    assert!(position("read-last-login") < position("exec"));
    let command = stub.commands.lock().unwrap().last().unwrap().clone();
    assert!(
        command.contains(" muxus-login 1797546250 192.168.2.144 2>/dev/null; exec '/bin/bash'"),
        "{command}"
    );
}

#[tokio::test]
async fn opens_the_integrated_shell_without_the_line_when_the_last_login_cannot_be_read() {
    let stub = Stub {
        probe_output: Some(
            BASH_ANSWER
                .replace("__MUXUS_UID__=", "__MUXUS_UID__=1")
                .replace(
                    "__MUXUS_MACHINE__=",
                    "__MUXUS_MACHINE__=x86_64-pc-linux-gnu",
                ),
        ),
        complete: true,
        ..Stub::default()
    };
    assert_eq!(
        open_remote_shell(&&stub, None, None).await.unwrap(),
        "terminal"
    );
    let command = stub.commands.lock().unwrap().last().unwrap().clone();
    assert!(
        command.starts_with(&format!("{}exec '/bin/bash'", messages())),
        "{command}"
    );
}

#[tokio::test]
async fn a_probe_without_an_answer_opens_a_plain_shell_after_five_seconds_on_a_host_nothing_is_known_about()
 {
    let stub = Stub {
        probe_times_out: true,
        ..Stub::default()
    };
    let memo = ShellProbeMemo::default();
    assert_eq!(
        open_remote_shell(&&stub, None, Some(&memo)).await.unwrap(),
        "plain"
    );
    assert_eq!(*stub.waits.lock().unwrap(), [Duration::from_secs(5)]);
    assert!(!memo.ran_command());
}

#[tokio::test]
async fn a_probe_waits_out_a_stalled_network_on_a_host_that_answered_before() {
    // The answer is on its way: a shell opened now would come without integration, and without
    // the COLORTERM most servers only take from it.
    let stub = Stub {
        probe_output: Some(BASH_ANSWER.into()),
        complete: true,
        ..Stub::default()
    };
    let memo = ShellProbeMemo::known_to_answer_from(true);
    assert_eq!(
        open_remote_shell(&&stub, None, Some(&memo)).await.unwrap(),
        "terminal"
    );
    assert_eq!(*stub.waits.lock().unwrap(), [Duration::from_secs(60)]);
    assert!(memo.ran_command() && memo.known_to_answer());
}

#[tokio::test]
async fn a_probe_stops_counting_on_a_host_that_stays_silent_through_the_longer_wait() {
    let stub = Stub {
        probe_times_out: true,
        ..Stub::default()
    };
    let memo = ShellProbeMemo::known_to_answer_from(true);
    assert_eq!(
        open_remote_shell(&&stub, None, Some(&memo)).await.unwrap(),
        "plain"
    );
    assert!(!memo.known_to_answer());
    // The next shell waits no longer than on any host.
    open_remote_shell(&&stub, None, Some(&memo)).await.unwrap();
    assert_eq!(
        *stub.waits.lock().unwrap(),
        [Duration::from_secs(60), Duration::from_secs(5)]
    );
}

#[test]
fn only_restores_absolute_unix_directories() {
    let plain = remote_shell_command(&bash(), "/home/u/.cache/muxus", None, None, None);
    assert_eq!(
        remote_shell_command(
            &bash(),
            "/home/u/.cache/muxus",
            Some("relative/path"),
            None,
            None
        ),
        plain
    );
    assert_eq!(
        remote_shell_command(
            &bash(),
            "/home/u/.cache/muxus",
            Some("C:\\work"),
            None,
            None
        ),
        plain
    );
    assert_eq!(
        remote_shell_command(
            &bash(),
            "/home/u/.cache/muxus",
            Some("/srv/bad\0path"),
            None,
            None
        ),
        plain
    );
}

#[tokio::test]
async fn changes_into_the_reconnect_directory_at_the_end_of_shell_startup() {
    let stub = Stub {
        probe_output: Some("__MUXUS_SHELL__=/usr/bin/zsh\n__MUXUS_HOME__=/home/u\n".into()),
        ..Stub::default()
    };
    open_remote_shell(&&stub, Some("/srv/project"), None)
        .await
        .unwrap();
    let writes = stub.writes.lock().unwrap().clone();
    let zshrc = &writes
        .iter()
        .find(|(p, _)| p.ends_with("/zsh/.zshrc"))
        .unwrap()
        .1;
    assert!(
        stub.commands
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .starts_with(&format!(
                "{}export MUXUS_RESTORE_CWD='/srv/project'; ",
                messages()
            ))
    );
    // After the user's .zshrc and the integration hooks, so neither undoes it.
    assert!(
        zshrc.find("builtin cd -- \"$MUXUS_RESTORE_CWD\"").unwrap()
            > zshrc.find("add-zsh-hook precmd").unwrap()
    );
    assert!(
        zshrc
            .trim_end()
            .ends_with("builtin unset MUXUS_RESTORE_CWD")
    );
}

// shell-integration.test.ts: the scripts the remote install shares with local terminals.

#[test]
fn emits_osc_133_command_reports_from_the_zsh_shim() {
    assert!(scripts::ZSHRC.contains("\\e]133;D;%s\\a"));
    assert!(scripts::ZSHRC.contains("\\e]133;C\\a"));
    assert!(scripts::ZSHRC.contains(scripts::SHELL_CWD_REPORT));
}

#[test]
fn sources_the_user_zsh_startup_files_before_hooking() {
    let rc = scripts::ZSHRC;
    assert!(
        rc.find("builtin source \"${ZDOTDIR:-$HOME}/.zshrc\"")
            .unwrap()
            < rc.find("add-zsh-hook precmd").unwrap()
    );
    assert!(ZSHENV.contains("builtin source \"${ZDOTDIR:-$HOME}/.zshenv\""));
}

#[test]
fn reports_via_ps0_and_prompt_command_in_the_bash_shim() {
    assert!(BASH_INIT.contains("PS0=\"\\[\\e]133;C\\a\\]${PS0-}\""));
    assert!(
        BASH_INIT
            .contains("PROMPT_COMMAND=\"__muxus_prompt_mark${PROMPT_COMMAND:+;$PROMPT_COMMAND}\"")
    );
    assert!(BASH_INIT.contains(scripts::SHELL_CWD_REPORT));
    assert!(BASH_INIT.starts_with("# Muxus SSH shell integration. Reproduce login startup first."));
}
