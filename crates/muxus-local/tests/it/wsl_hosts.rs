//! Port of `tests/unit/server/wsl-hosts.test.ts`.

use muxus_local::Platform;
use muxus_local::wsl::distributions::wsl_session_watch;
use muxus_local::wsl::hosts::{
    WslSocketRelay, WslTarget, WslTargetNamed, wsl_environment_argv, wsl_exec_args, wsl_host_key,
    wsl_relay_script, wsl_target_of,
};

use crate::wsl_distributions::golden;

fn tool_path() -> String {
    golden()["hostToolPath"].as_str().expect("a string").into()
}

fn watch() -> String {
    wsl_session_watch(&tool_path())
}

fn target(distribution: &str, user: Option<&str>) -> WslTarget {
    WslTarget {
        distribution: distribution.into(),
        user: user.map(String::from),
    }
}

const NO_ARGS: [&str; 0] = [];

// --- a WSL distribution as a host --------------------------------------------------------

#[test]
fn is_keyed_by_its_name_in_any_case_and_by_the_user_acted_as() {
    assert_eq!(wsl_host_key(&WslTarget::new("Ubuntu")), "wsl:ubuntu");
    assert_eq!(
        wsl_host_key(&target("Ubuntu", Some("root"))),
        "wsl:ubuntu:root"
    );
}

#[test]
fn is_read_from_the_way_a_shell_profile_names_it() {
    assert_eq!(
        wsl_target_of(Some("wsl.exe"), &["-d", "Ubuntu"]),
        Some(WslTargetNamed {
            distribution: Some("Ubuntu".into()),
            user: None,
        })
    );
    assert_eq!(
        wsl_target_of(
            Some("C:\\Windows\\System32\\wsl.exe"),
            &["-d", "Lab", "-u", "root"]
        ),
        Some(WslTargetNamed {
            distribution: Some("Lab".into()),
            user: Some("root".into()),
        })
    );
    // Plain wsl.exe is the default distribution: the profile does not say which.
    assert_eq!(
        wsl_target_of(Some("wsl.exe"), &NO_ARGS),
        Some(WslTargetNamed::default())
    );
    assert_eq!(wsl_target_of(Some("pwsh.exe"), &["-d", "Ubuntu"]), None);
    assert_eq!(wsl_target_of(None, &NO_ARGS), None);
}

#[test]
fn runs_one_program_in_it_from_the_home_folder_with_its_arguments_as_they_are() {
    assert_eq!(
        wsl_exec_args(
            &WslTarget::new("Ubuntu"),
            &["tmux", "new", "-s", "a b", "$HOME;\"x\""]
        ),
        [
            "-d",
            "Ubuntu",
            "--cd",
            "~",
            "--exec",
            "tmux",
            "new",
            "-s",
            "a b",
            "$HOME;\"x\""
        ]
    );
    assert_eq!(
        wsl_exec_args(&target("Lab", Some("root")), &["id"]),
        ["-d", "Lab", "-u", "root", "--cd", "~", "--exec", "id"]
    );
}

// --- reaching a Unix socket in a distribution --------------------------------------------

#[test]
fn takes_the_first_tool_the_distribution_has_and_says_what_is_missing_where_it_has_none() {
    let script = wsl_relay_script(&tool_path(), &WslSocketRelay::ALL);
    assert!(!script.contains('\n'));
    let order: Vec<usize> = WslSocketRelay::ALL
        .iter()
        .map(|relay| script.find(relay.command()).expect("the relay"))
        .collect();
    assert!(order.iter().all(|at| *at > 0));
    assert!(order.is_sorted());
    assert!(script.ends_with("install socat, python3 or perl\" >&2; exit 127"));
}

#[test]
fn can_be_held_to_one_tool() {
    let script = wsl_relay_script(&tool_path(), &[WslSocketRelay::Perl]);
    assert!(script.contains(WslSocketRelay::Perl.command()));
    assert!(!script.contains(WslSocketRelay::Socat.command()));
    assert!(!script.contains("python3 -c"));
}

#[test]
fn never_starts_a_rex_server_to_reach_one() {
    assert!(WslSocketRelay::Rex.command().contains("--autostart=false"));
}

#[test]
fn the_relays_are_the_typescripts() {
    let golden = golden();
    let text = |value: &serde_json::Value| value.as_str().expect("a string").to_string();
    for (relay, name) in WslSocketRelay::ALL
        .into_iter()
        .zip(["socat", "rex", "python3", "perl"])
    {
        assert_eq!(relay.command(), text(&golden["relays"][name]), "{name}");
    }
    assert_eq!(
        wsl_relay_script(&tool_path(), &WslSocketRelay::ALL),
        text(&golden["relayScript"])
    );
    assert_eq!(
        wsl_relay_script(&tool_path(), &[WslSocketRelay::Perl]),
        text(&golden["relayScriptPerl"])
    );
}

// --- the watcher that keeps a distribution running for its sessions ----------------------

#[test]
fn is_one_line_of_sh_and_one_watcher_per_user() {
    let watch = watch();
    assert!(!watch.contains('\n'));
    assert!(watch.contains("muxus-sessions-$(id -u).lock"));
    assert!(watch.contains("flock -n 9 || exit 0"));
}

#[test]
fn asks_rex_only_while_a_server_runs_without_starting_one_and_does_not_find_itself() {
    let watch = watch();
    assert!(watch.contains("pgrep -u \"$(id -u)\" -f \"rex server ru[n]\""));
    assert!(watch.contains("rex --autostart=false --color never ls --json"));
    assert!(!watch.contains("rex server run\""));
}

#[test]
fn keeps_its_lock_to_itself() {
    let watch = watch();
    // A tmux or Rex server started while it looks must not inherit the lock.
    for command in [
        "sleep 15",
        "tmux list-sessions >/dev/null 2>&1",
        "ls --json 2>/dev/null",
    ] {
        assert!(watch.contains(&format!("{command} 9>&-")), "{command}");
    }
}

// --- entering a container from inside a distribution -------------------------------------

fn argv() -> Vec<String> {
    ["docker", "exec", "-it", "node 1", "sh"]
        .map(String::from)
        .to_vec()
}

#[test]
fn runs_the_distributions_own_tool() {
    assert_eq!(
        wsl_environment_argv(Some("wsl.exe"), &["-d", "Lab"], argv(), Platform::Windows),
        [
            "wsl.exe", "-d", "Lab", "--cd", "~", "--exec", "docker", "exec", "-it", "node 1", "sh"
        ]
    );
    assert_eq!(
        wsl_environment_argv(
            Some("wsl.exe"),
            &["-d", "Lab", "-u", "root", "--cd", "/srv"],
            argv(),
            Platform::Windows
        ),
        [
            "wsl.exe", "-d", "Lab", "-u", "root", "--cd", "/srv", "--exec", "docker", "exec",
            "-it", "node 1", "sh"
        ]
    );
}

#[test]
fn leaves_every_other_command_as_it_is() {
    assert_eq!(
        wsl_environment_argv(Some("pwsh.exe"), &NO_ARGS, argv(), Platform::Windows),
        argv()
    );
    assert_eq!(
        wsl_environment_argv(None, &NO_ARGS, argv(), Platform::Windows),
        argv()
    );
    // Off Windows a program called wsl.exe is nothing special.
    assert_eq!(
        wsl_environment_argv(Some("wsl.exe"), &["-d", "Lab"], argv(), Platform::Linux),
        argv()
    );
}
