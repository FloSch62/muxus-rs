//! Port of tests/unit/server/login-messages.test.ts.

use std::sync::Mutex;

use super::*;
use crate::remote_shell_integration::RemoteFileKind;

/// 17 December 2026, 22:24:10 UTC.
const WHEN: i64 = 1_797_546_250;

#[derive(Clone, Default)]
struct Login {
    time: i64,
    line: Option<&'static str>,
    host: Option<&'static str>,
}

fn login(time: i64, host: &'static str) -> Login {
    Login {
        time,
        line: None,
        host: Some(host),
    }
}

fn at_console(time: i64) -> Login {
    Login {
        time,
        line: Some("tty1"),
        host: None,
    }
}

fn last(time: i64, host: Option<&str>) -> Option<LastLogin> {
    Some(LastLogin {
        time,
        host: host.map(str::to_string),
    })
}

/// One record as the C library lays it out, with the time in 32 or 64 bits.
fn record(time_bytes: usize, login: Option<&Login>) -> Vec<u8> {
    let mut bytes = vec![0u8; time_bytes + 32 + 256];
    let Some(login) = login else {
        return bytes;
    };
    bytes[..4].copy_from_slice(&(login.time as u32).to_le_bytes());
    let line = login.line.unwrap_or("pts/0").as_bytes();
    bytes[time_bytes..time_bytes + line.len()].copy_from_slice(line);
    let host = login.host.unwrap_or("").as_bytes();
    bytes[time_bytes + 32..time_bytes + 32 + host.len()].copy_from_slice(host);
    bytes
}

/// A lastlog file: a record per user id up to the highest one that logged in.
fn lastlog(time_bytes: usize, logins: &[(u64, Login)], records: Option<u64>) -> Vec<u8> {
    let count = records.unwrap_or_else(|| logins.iter().map(|(uid, _)| *uid).max().unwrap() + 1);
    (0..count)
        .flat_map(|uid| {
            let login = logins
                .iter()
                .find(|(id, _)| *id == uid)
                .map(|(_, login)| login);
            record(time_bytes, login)
        })
        .collect()
}

/// The part of an SFTP session the read uses, over a file kept in memory.
#[derive(Default)]
struct Sftp {
    file: Option<Vec<u8>>,
    fail_reads: bool,
    opened: Mutex<Vec<String>>,
}

impl Sftp {
    fn with(file: Vec<u8>) -> Self {
        Self {
            file: Some(file),
            ..Self::default()
        }
    }
}

impl RemoteShellSftp for Sftp {
    async fn stat(&self, _path: &str) -> Result<RemoteFileKind, String> {
        Err("not used".into())
    }
    async fn mkdir(&self, _path: &str, _mode: u32) -> Result<(), String> {
        Err("not used".into())
    }
    async fn write_file(&self, _path: &str, _content: &str, _mode: u32) -> Result<(), String> {
        Err("not used".into())
    }
    async fn read_records(
        &self,
        path: &str,
        first: (u64, u32),
        second: (u64, u32),
    ) -> Result<RecordsRead, String> {
        self.opened.lock().unwrap().push(path.to_string());
        let file = self
            .file
            .as_ref()
            .filter(|_| path == "/var/log/lastlog")
            .ok_or("No such file")?;
        if self.fail_reads {
            return Err("Failure".into());
        }
        let read = |(offset, length): (u64, u32)| {
            let start = usize::try_from(offset)
                .ok()
                .filter(|start| *start < file.len())?;
            let end = (start + length as usize).min(file.len());
            Some(file[start..end].to_vec())
        };
        Ok(RecordsRead {
            size: Some(file.len() as u64),
            records: [read(first), read(second)],
        })
    }
}

async fn read(sftp: &Sftp, uid: Option<u64>) -> Option<LastLogin> {
    read_last_login(sftp, uid, Some("x86_64-pc-linux-gnu")).await
}

#[test]
fn a_record_is_read_with_a_32_bit_and_with_a_64_bit_time() {
    let entry = login(WHEN, "192.168.2.144");
    let expected = last(WHEN, Some("192.168.2.144"));
    assert_eq!(
        parse_last_login(Some(&record(4, Some(&entry))), 4),
        expected
    );
    assert_eq!(
        parse_last_login(Some(&record(8, Some(&entry))), 8),
        expected
    );
}

#[test]
fn a_record_has_no_origin_after_a_login_at_the_console() {
    let entry = at_console(WHEN);
    assert_eq!(
        parse_last_login(Some(&record(4, Some(&entry))), 4),
        last(WHEN, None)
    );
}

#[test]
fn a_record_keeps_an_origin_only_if_it_reads_as_an_address_or_a_host_name() {
    for host in ["2001:db8::1", "fe80::1%eth0", "jump-01.lab.example.net"] {
        assert_eq!(
            parse_last_login(Some(&record(4, Some(&login(WHEN, host)))), 4),
            last(WHEN, Some(host))
        );
    }
    assert_eq!(
        parse_last_login(Some(&record(4, Some(&login(WHEN, "$(reboot)")))), 4),
        last(WHEN, None)
    );
}

#[test]
fn a_record_is_none_for_a_user_who_never_logged_in() {
    assert_eq!(parse_last_login(Some(&record(4, None)), 4), None);
    assert_eq!(parse_last_login(Some(&record(8, None)), 8), None);
    assert_eq!(parse_last_login(None, 4), None);
    // The file ended inside the record.
    let whole = record(4, Some(&login(WHEN, "")));
    assert_eq!(parse_last_login(Some(&whole[..100]), 4), None);
}

#[test]
fn a_record_is_not_taken_for_one_of_the_other_size() {
    // Root's record starts at the same place in both, so only its shape tells them apart.
    let entry = login(WHEN, "192.168.2.144");
    assert_eq!(
        parse_last_login(Some(&record(8, Some(&entry))[..292]), 4),
        None
    );
    let mut longer = record(4, Some(&entry));
    longer.extend([0u8; 4]);
    assert_eq!(parse_last_login(Some(&longer), 8), None);
}

#[test]
fn a_record_is_not_made_of_text_that_is_not_padded_with_zero_bytes() {
    let mut untidy = record(4, Some(&login(WHEN, "192.168.2.144")));
    untidy[4 + 20..4 + 29].copy_from_slice(b"left over");
    assert_eq!(parse_last_login(Some(&untidy), 4), None);
    let control = record(4, Some(&login(WHEN, "host\x1b[2Jname")));
    assert_eq!(parse_last_login(Some(&control), 4), None);
}

fn others() -> Vec<(u64, Login)> {
    vec![
        (0, at_console(WHEN - 500)),
        (1000, login(WHEN, "192.168.2.144")),
        (1001, login(WHEN - 90, "10.0.0.7")),
    ]
}

#[tokio::test]
async fn finds_a_user_among_the_others_whichever_size_the_time_takes() {
    for time_bytes in [4, 8] {
        // Root logged in at the console, the others over SSH.
        let sftp = Sftp::with(lastlog(time_bytes, &others(), None));
        assert_eq!(
            read(&sftp, Some(1000)).await,
            last(WHEN, Some("192.168.2.144"))
        );
        assert_eq!(
            read(&sftp, Some(1001)).await,
            last(WHEN - 90, Some("10.0.0.7"))
        );
        assert_eq!(read(&sftp, Some(0)).await, last(WHEN - 500, None));
        assert_eq!(*sftp.opened.lock().unwrap(), ["/var/log/lastlog"; 3]);
    }
}

#[tokio::test]
async fn has_none_for_a_user_who_never_logged_in_or_whose_record_lies_past_the_end() {
    let sftp = Sftp::with(lastlog(4, &others(), None));
    assert_eq!(read(&sftp, Some(999)).await, None);
    assert_eq!(read(&sftp, Some(5000)).await, None);
}

#[tokio::test]
async fn tells_the_sizes_apart_in_a_file_that_both_divide() {
    // 74 records of 292 bytes are as long as 73 of 296.
    let logins = [
        (5, login(WHEN, "10.0.0.7")),
        (6, login(WHEN - 1, "10.0.0.8")),
    ];
    for (time_bytes, records) in [(4, 74), (8, 73)] {
        let file = lastlog(time_bytes, &logins, Some(records));
        assert_eq!(file.len() % 292, 0);
        assert_eq!(file.len() % 296, 0);
        assert_eq!(
            read(&Sftp::with(file), Some(5)).await,
            last(WHEN, Some("10.0.0.7"))
        );
    }
}

#[tokio::test]
async fn has_none_on_a_host_without_the_file_or_when_the_server_answers_with_an_error() {
    assert_eq!(read(&Sftp::default(), Some(1000)).await, None);
    let failing = Sftp {
        fail_reads: true,
        ..Sftp::with(lastlog(4, &others(), None))
    };
    assert_eq!(read(&failing, Some(1000)).await, None);
}

#[tokio::test]
async fn reads_on_the_processors_that_store_the_low_byte_first_as_bash_and_zsh_name_them() {
    let sftp = Sftp::with(lastlog(8, &others(), None));
    for machine in [
        "aarch64-unknown-linux-gnu",
        "aarch64",
        "x86_64",
        "arm-unknown-linux-gnueabihf",
        "armv7l",
        "i686-pc-linux-gnu",
        "riscv64-unknown-linux-gnu",
        "powerpc64le-unknown-linux-gnu",
    ] {
        assert_eq!(
            read_last_login(&sftp, Some(1000), Some(machine)).await,
            last(WHEN, Some("192.168.2.144")),
            "{machine}"
        );
    }
}

#[tokio::test]
async fn leaves_the_file_alone_on_any_other_processor_and_without_a_user_id() {
    let sftp = Sftp::with(lastlog(4, &others(), None));
    for machine in [
        "s390x-ibm-linux-gnu",
        "powerpc64-unknown-linux-gnu",
        "mips-unknown-linux-gnu",
        "armeb",
        "aarch64_be",
        "",
    ] {
        assert_eq!(
            read_last_login(&sftp, Some(1000), Some(machine)).await,
            None,
            "{machine}"
        );
    }
    assert_eq!(read(&sftp, None).await, None);
    assert!(sftp.opened.lock().unwrap().is_empty());
}

#[test]
fn hands_the_last_login_to_the_script_as_two_arguments() {
    let plain = login_messages_command(None);
    assert!(plain.starts_with("command sh -c '"), "{plain}");
    assert!(plain.ends_with("' muxus-login 2>/dev/null; "), "{plain}");
    let from = login_messages_command(last(WHEN, Some("192.168.2.144")).as_ref());
    assert!(
        from.ends_with(&format!(" muxus-login {WHEN} 192.168.2.144 2>/dev/null; ")),
        "{from}"
    );
    let console = login_messages_command(last(WHEN, None).as_ref());
    assert!(
        console.ends_with(&format!(" muxus-login {WHEN} '' 2>/dev/null; ")),
        "{console}"
    );
}

#[cfg(unix)]
mod run_by_sh {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;

    /// A root folder to stand in for `/`, and a home in it.
    struct Host {
        root: tempfile::TempDir,
        home: PathBuf,
    }

    fn host(files: &[(&str, &str)]) -> Host {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let host = Host { root, home };
        for (file, content) in files {
            host.write(file, content);
        }
        host
    }

    impl Host {
        fn path(&self, file: &str) -> PathBuf {
            self.root.path().join(file.trim_start_matches('/'))
        }

        fn write(&self, file: &str, content: &str) {
            let path = self.path(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn print(&self, args: &[&str]) -> String {
            let script = login_messages_script(self.root.path().to_str().unwrap());
            run("sh", &script, args, &self.home)
        }
    }

    fn run(shell: &str, command: &str, args: &[&str], home: &Path) -> String {
        let mut process = Command::new(shell);
        process.arg("-c").arg(command);
        if !args.is_empty() || shell == "sh" {
            process.arg("muxus-login").args(args);
        }
        let output = process
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home)
            .env("TZ", "UTC")
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn prints_the_generated_part_then_the_message_of_the_day() {
        let host = host(&[
            ("/run/motd.dynamic", "Linux piDNS 6.1.21-v7+ armv7l\n"),
            (
                "/etc/motd",
                "\nThe programs included with the Debian GNU/Linux system are free software.\n",
            ),
        ]);
        assert_eq!(
            host.print(&[]),
            "Linux piDNS 6.1.21-v7+ armv7l\n\nThe programs included with the Debian GNU/Linux system are free software.\n"
        );
    }

    #[test]
    fn prints_nothing_on_a_host_that_has_no_message() {
        assert_eq!(host(&[]).print(&[]), "");
    }

    #[test]
    fn takes_the_first_of_the_files_that_is_there() {
        let host = host(&[
            ("/run/motd", "from /run\n"),
            ("/usr/lib/motd", "from /usr/lib\n"),
        ]);
        assert_eq!(host.print(&[]), "from /run\n");
        host.write("/etc/motd", "from /etc\n");
        assert_eq!(host.print(&[]), "from /etc\n");
    }

    #[test]
    fn prints_the_files_of_the_folders_by_name_an_earlier_folder_first() {
        let host = host(&[
            ("/etc/motd", "Welcome.\n"),
            ("/usr/lib/motd.d/10-insights", "insights\n"),
            ("/usr/lib/motd.d/20-vendor", "vendor, replaced\n"),
            ("/usr/lib/motd.d/30-quiet", "silenced\n"),
            ("/run/motd.d/20-vendor", "vendor, as the host runs\n"),
            ("/etc/motd.d/05 notice", "maintenance on Sunday\n"),
        ]);
        std::os::unix::fs::symlink("/dev/null", host.path("/etc/motd.d/30-quiet")).unwrap();
        assert_eq!(
            host.print(&[]),
            "Welcome.\nmaintenance on Sunday\ninsights\nvendor, as the host runs\n"
        );
    }

    #[test]
    fn ends_a_message_that_has_no_line_end_of_its_own() {
        let host = host(&[
            ("/etc/motd", "no line end"),
            ("/etc/motd.d/cockpit", "Web console: https://box:9090/"),
        ]);
        assert_eq!(
            host.print(&[]),
            "no line end\nWeb console: https://box:9090/\n"
        );
    }

    #[test]
    fn says_nothing_to_a_user_with_a_hushlogin() {
        let host = host(&[("/etc/motd", "Welcome.\n"), ("/var/log/lastlog", "")]);
        host.write("/home/.hushlogin", "");
        assert_eq!(host.print(&[&WHEN.to_string(), "192.168.2.144"]), "");
    }

    // The record and GNU `date` are Linux's.
    #[cfg(target_os = "linux")]
    mod with_the_last_login {
        use super::*;

        #[test]
        fn prints_it_after_the_message_of_the_day_as_sshd_words_it() {
            let host = host(&[("/etc/motd", "Welcome.\n"), ("/var/log/lastlog", "")]);
            assert_eq!(
                host.print(&[&WHEN.to_string(), "192.168.2.144"]),
                "Welcome.\nLast login: Thu Dec 17 22:24:10 2026 from 192.168.2.144\n"
            );
        }

        #[test]
        fn pads_the_day_as_ctime_does_and_leaves_out_an_origin_it_was_not_given() {
            let host = host(&[("/var/log/lastlog", "")]);
            // 7 December 2026, 06:05:04 UTC.
            let seventh = WHEN - 10 * 86_400 - 16 * 3600 - 19 * 60 - 6;
            assert_eq!(
                host.print(&[&seventh.to_string(), ""]),
                "Last login: Mon Dec  7 06:05:04 2026\n"
            );
        }

        #[test]
        fn leaves_it_out_when_the_record_was_not_written_on_the_way_in() {
            let host = host(&[("/etc/motd", "Welcome.\n"), ("/var/log/lastlog", "")]);
            let last_year =
                std::time::SystemTime::now() - std::time::Duration::from_secs(365 * 86_400);
            std::fs::File::options()
                .write(true)
                .open(host.path("/var/log/lastlog"))
                .unwrap()
                .set_modified(last_year)
                .unwrap();
            assert_eq!(
                host.print(&[&WHEN.to_string(), "192.168.2.144"]),
                "Welcome.\n"
            );
        }

        #[test]
        fn leaves_it_out_on_a_host_without_the_file() {
            let host = host(&[("/etc/motd", "Welcome.\n")]);
            assert_eq!(
                host.print(&[&WHEN.to_string(), "192.168.2.144"]),
                "Welcome.\n"
            );
        }
    }

    #[test]
    fn runs_as_the_start_of_a_command_in_bash_and_zsh_and_goes_on_to_the_rest() {
        let installed = |shell: &str| {
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .any(|folder| folder.join(shell).exists())
        };
        for shell in ["bash", "zsh"].into_iter().filter(|shell| installed(shell)) {
            // The real paths of this computer, so a .hushlogin keeps its own messages out.
            let host = host(&[]);
            host.write("/home/.hushlogin", "");
            let command = format!(
                "{}echo started",
                login_messages_command(last(WHEN, Some("192.168.2.144")).as_ref())
            );
            assert_eq!(
                run(shell, &command, &[], &host.home),
                "started\n",
                "{shell}"
            );
        }
    }
}
