//! `tests/unit/client/quick-launcher-results.test.ts` and the launcher half of
//! `tests/unit/client/always-on-top.test.ts`.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use muxus_core::api::{SavedHostKind, SessionLogStatus};
use muxus_core::protocol::{LocalProfile, SavedHostSessionProfile, SshProfile, TelnetProfile};
use muxus_store::prefs::command_buttons::default_command_group;
use serde_json::json;

use super::*;
use crate::features::launcher::search::{RESULT_LIMIT, select_quick_launcher_items};
use crate::keymap::commands::build_commands_on;
use crate::model::HostMetadata;
use crate::state::workspace_layout::PaneTool;

/// The moment the tests take for now: noon, so that a whole number of days before it is
/// that many calendar days before it wherever the tests run.
fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-22T12:00:00Z")
        .unwrap()
        .with_timezone(&Utc)
}

fn days_ago(days: i64) -> String {
    (now() - Duration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn session(host: &str, status: SessionLogStatus) -> SessionLogSummary {
    SessionLogSummary {
        id: format!(
            "{host}-{}",
            if status == SessionLogStatus::Active {
                "active"
            } else {
                "completed"
            }
        ),
        profile_key: format!("ssh:{host}"),
        title: host.into(),
        label: None,
        kind: "ssh".into(),
        host: host.into(),
        started_at: "2026-12-22T10:00:00.000Z".into(),
        ended_at: None,
        status,
        paused: false,
        capture_input: false,
        pinned: false,
        event_count: 1,
        raw_bytes: 1,
        normalized_bytes: 1,
        part_count: 1,
        snippet: None,
        match_count: None,
    }
}

/// A result as the catalog holds it, with the lowest priority one has.
fn saved(kind: QuickLauncherKind, label: &str, detail: &str) -> LauncherResult {
    LauncherResult {
        item: QuickLauncherItem::new(format!("{}:{label}", kind.as_str()), label, detail)
            .kind(kind),
        payload: LauncherPayload::QuickConnect {
            target: label.into(),
        },
    }
}

fn host(label: &str) -> LauncherResult {
    saved(QuickLauncherKind::Host, label, "")
}

fn host_at(label: &str, detail: &str) -> LauncherResult {
    saved(QuickLauncherKind::Host, label, detail)
}

/// What a test's catalog is built from; `emptyCatalog` with what the test adds.
#[derive(Default)]
struct Catalog {
    tabs: Vec<TerminalTab>,
    active_id: Option<&'static str>,
    recent_tab_ids: Vec<String>,
    ssh_hosts: Vec<SshHostEntry>,
    saved_hosts: Vec<SavedHostProfile>,
    workspaces: Vec<WorkspaceSummary>,
    active_workspace_id: Option<&'static str>,
    commands: Vec<CommandButton>,
    command_groups: Vec<CommandButtonGroup>,
    shown_command_group: Option<&'static str>,
    local_shell_profiles: Vec<LocalShellProfileConfig>,
    tunnels: Vec<TunnelRecord>,
    forwards: Vec<ForwardInfo>,
    disconnected: bool,
}

impl Catalog {
    fn results(&self) -> Vec<LauncherResult> {
        let counts = HashMap::new();
        let groups = if self.command_groups.is_empty() {
            vec![default_command_group()]
        } else {
            self.command_groups.clone()
        };
        build_catalog_results(CatalogInput {
            tabs: &self.tabs,
            active_id: self.active_id,
            recent_tab_ids: &self.recent_tab_ids,
            ssh_hosts: &self.ssh_hosts,
            saved_hosts: &self.saved_hosts,
            workspaces: &self.workspaces,
            active_workspace_id: self.active_workspace_id,
            open_workspace_window_counts: &counts,
            commands: &self.commands,
            command_groups: &groups,
            shown_command_group: self.shown_command_group.unwrap_or("default"),
            vault: None,
            local_shell_profiles: &self.local_shell_profiles,
            wsl_shell_profiles: &[],
            tunnels: &self.tunnels,
            forwards: &self.forwards,
            active_connected: !self.disconnected,
            now_ms: now().timestamp_millis(),
        })
    }

    fn start(&self, query: &str) -> Vec<LauncherResult> {
        select_quick_launcher_items(&self.results(), query, RESULT_LIMIT)
            .into_iter()
            .cloned()
            .collect()
    }

    fn ids(&self, query: &str) -> Vec<String> {
        self.start(query)
            .into_iter()
            .map(|result| result.item.id)
            .collect()
    }
}

fn no_session(keybindings: &KeybindingOverrides) -> ActionInput<'_> {
    ActionInput {
        editing_host: false,
        active_files: false,
        active_line: LineState::None,
        active_break: false,
        active_special_keys: None,
        active_system_open_ssh: false,
        active_editor: false,
        source_control: true,
        always_on_top: false,
        keybindings,
    }
}

fn kind_and_label(results: Vec<&LauncherResult>) -> Vec<String> {
    results
        .into_iter()
        .map(|result| format!("{} {}", result.kind().as_str(), result.item.label))
        .collect()
}

/// What a query finds among `others`, what the query itself makes and the actions.
fn ranked(query: &str, others: Vec<LauncherResult>, history: &[SessionLogSummary]) -> Vec<String> {
    let keybindings = KeybindingOverrides::default();
    let names = HashSet::new();
    let mut all = others;
    all.extend(build_query_results(QueryInput {
        ssh_hosts: &[],
        saved_hosts: &[],
        environment_names: &names,
        history,
        history_query: "",
        direct_target: query,
    }));
    all.extend(build_action_results(no_session(&keybindings)));
    kind_and_label(select_quick_launcher_items(&all, query, RESULT_LIMIT))
}

fn command(id: &str, label: &str, text: &str, send_enter: bool) -> CommandButton {
    CommandButton {
        id: id.into(),
        label: label.into(),
        command: text.into(),
        send_enter,
        group_id: None,
        color: None,
        secret_id: None,
        shortcut: None,
    }
}

fn tunnel(value: serde_json::Value) -> TunnelRecord {
    serde_json::from_value(value).unwrap()
}

fn tab(id: &str, target: &str) -> TerminalTab {
    TerminalTab {
        status: TabStatus::Connected,
        ..TerminalTab::fresh(
            id,
            "",
            target,
            Some(SessionProfile::Ssh(SshProfile::new(target))),
        )
    }
}

fn ssh_host(alias: &str, last_connected_at: Option<String>) -> SshHostEntry {
    SshHostEntry {
        alias: alias.into(),
        aliases: vec![alias.into()],
        file: "config".into(),
        resolved: muxus_core::api::ResolvedHostSettings {
            hostname: format!("{alias}.test"),
            port: 22,
            ..Default::default()
        },
        metadata: Some(HostMetadata {
            profile_id: format!("ssh:{alias}"),
            group: Some("Production/Data".into()),
            connect_count: u64::from(last_connected_at.is_some()),
            last_connected_at,
            ..Default::default()
        }),
        description: None,
        options: Default::default(),
    }
}

fn workspace(id: &str, last_opened_at: String) -> WorkspaceSummary {
    WorkspaceSummary {
        id: id.into(),
        name: id.into(),
        is_locked: false,
        is_startup: false,
        created_at: last_opened_at.clone(),
        updated_at: last_opened_at.clone(),
        last_opened_at: Some(last_opened_at),
    }
}

// quick launcher ranking

#[test]
fn offers_to_connect_to_a_bare_word_below_every_other_match() {
    assert_eq!(
        ranked(
            "cache",
            vec![host("cache-01"), host_at("web-01", "cache.example.test")],
            &[]
        ),
        [
            "host cache-01",
            "host web-01",
            "quick-connect Connect to cache"
        ]
    );
    assert_eq!(
        ranked("settings", vec![], &[])[..2],
        ["action Open settings", "quick-connect Connect to settings"]
    );
    // The row's own label starts with this word, which would rank it higher.
    assert_eq!(
        ranked("connect", vec![host_at("db", "connect")], &[])
            .last()
            .unwrap(),
        "quick-connect Connect to connect"
    );
    // Whether the history has arrived must not change what Enter does.
    assert_eq!(
        ranked(
            "lab-7",
            vec![],
            &[session("lab-7", SessionLogStatus::Active)]
        ),
        ["quick-connect Connect to lab-7", "history lab-7"]
    );
    assert_eq!(
        ranked("nowhere", vec![], &[]),
        ["quick-connect Connect to nowhere"]
    );
}

#[test]
fn keeps_an_address_with_an_at_a_colon_or_a_dot_in_it_first() {
    for target in ["admin@web", "web:2222", "web.example"] {
        assert_eq!(
            ranked(target, vec![host(target)], &[])[0],
            format!("quick-connect Connect to {target}"),
            "{target}"
        );
    }
}

#[test]
fn ranks_what_enter_runs_at_once_below_a_host_that_matches_as_well() {
    let running = Catalog {
        commands: vec![command("c", "Prod deploy", "make deploy", true)],
        tunnels: vec![tunnel(json!({
            "id": "t", "name": "Prod database", "target": "bastion", "type": "dynamic",
            "bindPort": 1080, "autoStart": false, "autoReconnect": false,
            "createdAt": "", "updatedAt": "",
        }))],
        forwards: vec![
            serde_json::from_value(json!({
                "id": "f", "tunnelId": "t", "connId": "c", "type": "dynamic", "bindPort": 1080,
                "status": "active", "origin": "manual", "lifecycle": "independent",
            }))
            .unwrap(),
        ],
        ..Default::default()
    }
    .results();
    let with = |others: Vec<LauncherResult>| {
        let mut all = running.clone();
        all.extend(others);
        all
    };
    assert_eq!(
        ranked("prod", with(vec![host("prod-01")]), &[]),
        [
            "host prod-01",
            "command Prod deploy",
            "tunnel Prod database",
            "quick-connect Connect to prod"
        ]
    );
    // Also one that has the word only somewhere in its name.
    assert_eq!(
        ranked(
            "deploy",
            with(vec![
                host("ci-deploy"),
                saved(QuickLauncherKind::Tab, "autodeploy", "")
            ]),
            &[]
        ),
        [
            "host ci-deploy",
            "tab autodeploy",
            "command Prod deploy",
            "quick-connect Connect to deploy"
        ]
    );
    // A better match still comes first, and an empty launcher keeps its order.
    assert_eq!(
        ranked(
            "prod deploy",
            with(vec![host_at("web-01", "prod deploy")]),
            &[]
        )[0],
        "command Prod deploy"
    );
    let mut first = vec![host("prod-01")];
    first.extend(running.clone());
    assert_eq!(
        ranked("", first, &[]),
        ["tunnel Prod database", "command Prod deploy"]
    );
}

#[test]
fn offers_to_connect_before_what_enter_runs_at_once_and_only_its_text_or_target_matches() {
    let catalog = Catalog {
        commands: vec![command("c", "Nightly copy", "rsync -a . nas:/backup", true)],
        tunnels: vec![tunnel(json!({
            "id": "t", "name": "Grafana", "target": "bastion", "type": "local", "bindPort": 3000,
            "targetHost": "nas", "targetPort": 3000, "autoStart": false, "autoReconnect": false,
            "createdAt": "", "updatedAt": "",
        }))],
        ..Default::default()
    }
    .results();
    assert_eq!(
        ranked(
            "nas",
            catalog.clone(),
            &[session("nas", SessionLogStatus::Active)]
        ),
        [
            "quick-connect Connect to nas",
            "command Nightly copy",
            "tunnel Grafana",
            "history nas"
        ]
    );
    assert_eq!(
        ranked("nightly", catalog.clone(), &[])[0],
        "command Nightly copy"
    );
    // Nobody connects to two words, and the history must not come first once it is there.
    assert_eq!(
        ranked(
            "rsync nas",
            catalog,
            &[session("rsync nas", SessionLogStatus::Active)]
        ),
        ["command Nightly copy", "history rsync nas"]
    );
}

#[test]
fn sends_no_key_to_the_session_for_a_word_that_is_only_what_the_key_is_for() {
    let keybindings = KeybindingOverrides::default();
    let connected = build_action_results(ActionInput {
        active_line: LineState::Ready,
        active_break: true,
        active_special_keys: Some(SpecialKeys::Libvirt),
        ..no_session(&keybindings)
    });
    let first = |query: &str| {
        let names = HashSet::new();
        let mut all = build_query_results(QueryInput {
            ssh_hosts: &[],
            saved_hosts: &[],
            environment_names: &names,
            history: &[],
            history_query: "",
            direct_target: query,
        });
        all.extend(connected.clone());
        select_quick_launcher_items(&all, query, RESULT_LIMIT)[0]
            .item
            .label
            .clone()
    };
    for word in ["router", "cisco", "virsh", "logout", "rommon"] {
        assert_eq!(first(word), format!("Connect to {word}"), "{word}");
    }
    assert_eq!(first("ctrl+d"), "Send Ctrl+D");
    assert_eq!(first("send break"), "Send BREAK");
}

#[test]
fn ranks_what_cannot_be_used_now_below_what_can_but_above_an_offer_to_connect() {
    let command = Catalog {
        disconnected: true,
        commands: vec![command("c", "cache", "flush", true)],
        ..Default::default()
    }
    .results()
    .remove(0);
    assert_eq!(
        ranked(
            "cache",
            vec![
                command,
                host("cache-01"),
                host_at("web-01", "cache.example.test")
            ],
            &[]
        ),
        [
            "host cache-01",
            "host web-01",
            "command cache",
            "quick-connect Connect to cache"
        ]
    );
    // Not when the word is not even in its name.
    assert_eq!(
        ranked("ftp", vec![], &[])[..2],
        ["quick-connect Connect to ftp", "action Toggle file browser"]
    );
}

#[test]
fn ranks_a_word_in_the_name_above_a_part_of_a_word() {
    let mut container = saved(QuickLauncherKind::Environment, "node-exporter", "");
    container.item.priority = 140;
    assert_eq!(
        ranked("port", vec![container], &[])[..2],
        ["action Open port forwarding", "environment node-exporter"]
    );
}

#[test]
fn ranks_session_history_below_every_other_result() {
    let history = [
        session("web-01", SessionLogStatus::Completed),
        session("web-01", SessionLogStatus::Active),
    ];
    assert_eq!(
        ranked(
            "web-01",
            vec![
                host("web-01"),
                saved(QuickLauncherKind::Tab, "web-01", ""),
                saved(QuickLauncherKind::Workspace, "Night", "web-01")
            ],
            &history
        ),
        [
            "host web-01",
            "tab web-01",
            "workspace Night",
            "quick-connect Connect to web-01",
            "history web-01",
            "history web-01"
        ]
    );
    assert_eq!(
        ranked("logs", vec![], &[session("logs", SessionLogStatus::Active)])[0],
        "action Open session history"
    );
}

// quick launcher before anything is typed

#[test]
fn starts_with_the_tab_before_and_leaves_out_the_one_in_front() {
    let catalog = Catalog {
        tabs: vec![
            tab("a", "web-01"),
            tab("b", "web-02"),
            tab("c", "db"),
            TerminalTab {
                status: TabStatus::Closed,
                ..tab("d", "web-01")
            },
        ],
        active_id: Some("a"),
        recent_tab_ids: vec!["a".into(), "c".into(), "d".into()],
        ..Default::default()
    };
    assert_eq!(catalog.ids(""), ["tab:c", "tab:d", "tab:b"]);
    // Typed, every tab is found, the one in front first.
    assert_eq!(catalog.ids("web"), ["tab:a", "tab:b", "tab:d"]);
}

#[test]
fn goes_back_to_the_host_monitor_but_lets_a_typed_word_open_other_things_first() {
    let monitor = TerminalTab {
        view: Some(ViewKind::Monitor),
        ..TerminalTab::fresh("m", "", "Host monitor", None)
    };
    let catalog = Catalog {
        tabs: vec![tab("a", "web-01"), monitor],
        active_id: Some("a"),
        recent_tab_ids: vec!["a".into(), "m".into()],
        ssh_hosts: vec![ssh_host("monitor-db", None)],
        ..Default::default()
    };
    assert_eq!(catalog.ids(""), ["tab:m"]);
    assert_eq!(catalog.ids("monitor"), ["host:ssh:monitor-db", "tab:m"]);
    assert_eq!(
        catalog.start("")[0].item.detail,
        "Statistics of every connected host"
    );
}

#[test]
fn goes_on_with_the_hosts_used_last_that_are_not_open_then_the_other_workspaces() {
    let saved_host = |id: &str, last_connected_at: String| SavedHostProfile {
        id: id.into(),
        kind: SavedHostKind::Telnet,
        name: id.into(),
        profile: SavedHostSessionProfile::Telnet(TelnetProfile {
            profile_id: None,
            host: id.into(),
            port: 23,
        }),
        metadata: HostMetadata {
            profile_id: id.into(),
            connect_count: 1,
            last_connected_at: Some(last_connected_at),
            ..Default::default()
        },
        created_at: String::new(),
        updated_at: String::new(),
    };
    let catalog = Catalog {
        tabs: vec![tab("a", "web-01")],
        active_id: Some("a"),
        ssh_hosts: vec![
            ssh_host("old", Some(days_ago(5))),
            ssh_host("never", None),
            ssh_host("web-01", Some(days_ago(0))),
            ssh_host("db-01", Some(days_ago(0))),
        ],
        saved_hosts: vec![saved_host("switch", days_ago(1))],
        workspaces: vec![
            workspace("Lab", days_ago(0)),
            workspace("Old", days_ago(9)),
            workspace("Night", days_ago(1)),
        ],
        active_workspace_id: Some("Lab"),
        local_shell_profiles: vec![LocalShellProfileConfig {
            id: "bash".into(),
            name: "Bash".into(),
            shell: "bash".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let results = catalog.start("");
    assert_eq!(
        results
            .iter()
            .map(|result| result.item.id.as_str())
            .collect::<Vec<_>>(),
        [
            "host:ssh:db-01",
            "host:profile:switch",
            "host:ssh:old",
            "workspace:Night",
            "workspace:Old",
            "local-shell:bash"
        ]
    );
    assert_eq!(
        results[..3]
            .iter()
            .map(|result| result.item.detail_when_empty.as_deref().unwrap())
            .collect::<Vec<_>>(),
        [
            "Production / Data · last used today",
            "last used yesterday",
            "Production / Data · last used 5 days ago"
        ]
    );
    // Until something is typed the row says when, afterwards where.
    assert_eq!(
        results[0].secondary(false),
        "Production / Data · last used today"
    );
    assert_eq!(results[0].secondary(true), "Production / Data · db-01.test");

    let many = Catalog {
        ssh_hosts: (0..12)
            .map(|index| ssh_host(&format!("host-{index}"), Some(days_ago(index))))
            .collect(),
        ..Default::default()
    };
    assert_eq!(
        many.ids(""),
        (0..8)
            .map(|index| format!("host:ssh:host-{index}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(many.ids("host-11"), ["host:ssh:host-11"]);
}

#[test]
fn offers_a_host_of_which_only_the_file_browser_is_open() {
    let files = TerminalTab {
        tool: Some(PaneTool::Files),
        ..tab("a", "web-01")
    };
    let catalog = |tabs: Vec<TerminalTab>| Catalog {
        tabs,
        active_id: Some("a"),
        ssh_hosts: vec![ssh_host("web-01", Some(days_ago(0)))],
        ..Default::default()
    };
    assert_eq!(catalog(vec![files.clone()]).ids(""), ["host:ssh:web-01"]);
    assert_eq!(catalog(vec![files, tab("b", "web-01")]).ids(""), ["tab:b"]);
}

#[test]
fn leaves_out_the_file_in_front_of_you() {
    let file = TerminalTab {
        editor_paths: vec!["/etc/hosts".into()],
        active_editor_path: Some("/etc/hosts".into()),
        ..tab("a", "web-01")
    };
    let catalog = |tab: TerminalTab| Catalog {
        tabs: vec![tab],
        active_id: Some("a"),
        ..Default::default()
    };
    assert!(catalog(file.clone()).ids("").is_empty());
    assert_eq!(
        catalog(TerminalTab {
            terminal_shown: Some(true),
            ..file
        })
        .ids(""),
        ["editor:a:/etc/hosts"]
    );
}

#[test]
fn shows_the_folder_and_kind_of_a_running_terminal_and_is_still_found_by_its_state_and_address() {
    let catalog = Catalog {
        tabs: vec![
            TerminalTab {
                terminal_cwd: Some("/var/log".into()),
                ..tab("a", "web-01")
            },
            TerminalTab {
                status: TabStatus::Closed,
                terminal_cwd: Some("/srv".into()),
                ..tab("b", "web-01")
            },
        ],
        ..Default::default()
    };
    let results = catalog.start("");
    assert_eq!(
        results
            .iter()
            .map(|result| result.item.shown_detail.as_deref())
            .collect::<Vec<_>>(),
        [Some("/var/log · SSH"), None]
    );
    assert_eq!(results[0].secondary(false), "/var/log · SSH");
    assert_eq!(
        results[1].secondary(true),
        "Disconnected — reconnect · SSH · web-01"
    );
    assert!(
        catalog
            .ids("connected web-01")
            .contains(&"tab:a".to_owned())
    );
}

#[test]
fn names_a_comparison_open_beside_the_files_by_what_it_compares() {
    let path = format!(
        "git-diff:{}",
        json!([
            { "kind": "local" },
            "/srv/app",
            {
                "title": "main.rs (Working Tree)",
                "original": { "path": "src/main.rs", "ref": "HEAD" },
                "modified": { "path": "src/main.rs" },
            }
        ])
    );
    let catalog = Catalog {
        tabs: vec![TerminalTab {
            editor_paths: vec![path.clone(), "/etc/hosts".into()],
            ..tab("a", "web-01")
        }],
        ..Default::default()
    };
    let results = catalog.results();
    assert_eq!(results[1].item.id, format!("editor:a:{path}"));
    assert_eq!(results[1].item.label, "main.rs (Working Tree)");
    assert_eq!(results[1].item.detail, "web-01 · /srv/app/src/main.rs");
    assert_eq!(
        results[1].item.keywords,
        ["editor", "changes", "/srv/app/src/main.rs"]
    );
    assert_eq!(results[2].item.label, "hosts");
    assert_eq!(
        results[2].item.keywords,
        ["editor", "remote file", "/etc/hosts"]
    );
}

// quick launcher actions

fn found(query: &str, source_control: bool) -> Vec<String> {
    let keybindings = KeybindingOverrides::default();
    let actions = build_action_results(ActionInput {
        source_control,
        ..no_session(&keybindings)
    });
    select_quick_launcher_items(&actions, query, RESULT_LIMIT)
        .into_iter()
        .map(|result| result.item.label.clone())
        .collect()
}

#[test]
fn finds_the_panels_by_the_names_the_sidebar_gives_them() {
    assert_eq!(found("workloads", true), ["Open workloads"]);
    assert_eq!(found("containers vms", true), ["Open workloads"]);
    assert_eq!(found("source control", true), ["Open source control"]);
    assert!(found("source control", false).is_empty());
}

#[test]
fn lists_scripts_and_find_once_and_settings_by_what_is_in_them() {
    assert_eq!(found("scripts", true), ["Run a script on hosts…"]);
    assert_eq!(found("find", true), ["Find in terminal"]);
    for word in ["theme", "dark mode", "paste", "right-click", "import"] {
        assert!(
            found(word, true).contains(&"Open settings".to_owned()),
            "{word}"
        );
    }
}

#[test]
fn leads_to_the_hosts_by_the_name_of_their_tab_and_does_not_open_a_second_editor() {
    let force = "Force reconnect all remote sessions".to_owned();
    assert_eq!(found("hosts", true)[0], "Open hosts tab");
    // "Sessions" was its name before. No session ends by typing that and Enter.
    assert!(found("sessions", true).contains(&force));
    assert_ne!(found("sessions", true)[0], force);
    assert_eq!(found("force", true)[0], force);
    assert!(found("sessions", true).contains(&"Open hosts tab".to_owned()));
    let keybindings = KeybindingOverrides::default();
    let add = |editing_host: bool| {
        build_action_results(ActionInput {
            editing_host,
            ..no_session(&keybindings)
        })
        .into_iter()
        .find(|result| result.item.label == "Add host…")
        .unwrap()
    };
    assert_eq!(add(false).disabled_reason(), None);
    assert_eq!(
        add(true).disabled_reason(),
        Some("Close the open host editor first")
    );
}

#[test]
fn offers_the_way_to_the_open_files_only_while_there_are_some() {
    let to_files = "Switch between terminal and open files".to_owned();
    assert!(!found("switch", true).contains(&to_files));
    let keybindings = KeybindingOverrides::default();
    let with_file = build_action_results(ActionInput {
        active_editor: true,
        ..no_session(&keybindings)
    });
    assert!(
        select_quick_launcher_items(&with_file, "switch", RESULT_LIMIT)
            .into_iter()
            .any(|result| result.item.label == to_files)
    );
}

// quick launcher catalog

#[test]
fn resolves_command_groups_and_keeps_stale_command_text_out_of_secret_results() {
    let group = CommandButtonGroup {
        id: "ops".into(),
        name: "Operations".into(),
    };
    let in_group = |mut button: CommandButton, group: &str| {
        button.group_id = Some(group.into());
        button
    };
    let mut enable = in_group(command("three", "Enable", "stale text", true), "ops");
    enable.secret_id = Some("s1".into());
    let results = Catalog {
        command_groups: vec![default_command_group(), group],
        shown_command_group: Some("ops"),
        commands: vec![
            in_group(command("one", "Status", "status", true), "ops"),
            in_group(command("two", "Other", "ls", false), "removed"),
            enable,
        ],
        ..Default::default()
    }
    .results();
    assert_eq!(
        results
            .iter()
            .map(|result| (result.item.detail.as_str(), result.item.show_when_empty))
            .collect::<Vec<_>>(),
        [
            ("Operations · Run · status", true),
            ("Default · Insert · ls", false),
            ("Operations · Types secret", true)
        ]
    );
    assert!(!results[2].item.keywords.contains(&"stale text".to_owned()));
}

#[test]
fn does_not_find_every_ssh_host_by_the_path_of_its_config_file() {
    let results = Catalog {
        ssh_hosts: vec![SshHostEntry {
            alias: "web-01".into(),
            aliases: vec!["web-01".into()],
            file: "/home/deploy/.ssh/config".into(),
            description: Some("Front end".into()),
            resolved: muxus_core::api::ResolvedHostSettings {
                hostname: "10.0.0.1".into(),
                user: Some("root".into()),
                ..Default::default()
            },
            metadata: None,
            options: Default::default(),
        }],
        ..Default::default()
    }
    .results();
    let found = |query: &str| -> Vec<String> {
        select_quick_launcher_items(&results, query, RESULT_LIMIT)
            .into_iter()
            .map(|result| result.item.label.clone())
            .collect()
    };
    for word in ["home", "deploy", "config"] {
        assert!(found(word).is_empty(), "{word}");
    }
    for word in ["web", "front", "10.0", "root"] {
        assert_eq!(found(word), ["web-01"], "{word}");
    }
}

#[test]
fn does_not_offer_an_ad_hoc_connection_for_a_known_environment_name() {
    let names: HashSet<String> = ["lab-switch".to_owned()].into();
    let query = |direct_target: &'static str| {
        build_query_results(QueryInput {
            ssh_hosts: &[],
            saved_hosts: &[],
            environment_names: &names,
            history: &[],
            history_query: "",
            direct_target,
        })
    };
    assert!(query(" Lab-Switch ").is_empty());
    let results = query(" admin@lab-switch ");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].kind(), QuickLauncherKind::QuickConnect);
    assert_eq!(
        results[0].payload,
        LauncherPayload::QuickConnect {
            target: "admin@lab-switch".into()
        }
    );
}

#[test]
fn shows_why_a_system_ssh_session_cannot_use_sftp_and_omits_unavailable_key_commands() {
    let keybindings = KeybindingOverrides::default();
    let actions = build_action_results(ActionInput {
        active_line: LineState::Ready,
        active_system_open_ssh: true,
        ..no_session(&keybindings)
    });
    let by_id = |id: &str| actions.iter().find(|result| result.item.id == id);
    assert!(
        by_id("action:sftp")
            .unwrap()
            .disabled_reason()
            .unwrap()
            .contains("system OpenSSH")
    );
    assert!(by_id("keymap:terminal.send-break").is_none());
    assert!(by_id("keymap:terminal.send-text-file").is_some());
}

/// The dialog that was "Follow shared sessions" is found by its old name, too.
#[test]
fn finds_shared_hosts_by_their_old_name_too() {
    let keybindings = KeybindingOverrides::default();
    let actions = build_action_results(no_session(&keybindings));
    let entry = actions
        .iter()
        .find(|result| result.item.id == "action:shared-sessions")
        .expect("shared hosts listed");
    assert_eq!(entry.item.label, "Follow shared hosts…");
    for query in ["shared hosts", "shared sessions", "mxtsessions"] {
        let found = select_quick_launcher_items(&actions, query, RESULT_LIMIT);
        assert!(
            found
                .iter()
                .any(|result| result.item.id == "action:shared-sessions"),
            "{query}"
        );
    }
}

// always-on-top.test.ts

#[test]
fn leaves_always_on_top_out_where_the_window_cannot_stay_on_top() {
    let keybindings = KeybindingOverrides::default();
    let commands = build_commands_on(false, false);
    assert!(
        commands
            .iter()
            .all(|command| command.id != "app.always-on-top")
    );
    assert!(
        build_action_results_of(no_session(&keybindings), &commands)
            .iter()
            .all(|result| result.item.id != "keymap:app.always-on-top")
    );
}

#[test]
fn shows_in_the_launcher_that_always_on_top_is_on() {
    let keybindings = KeybindingOverrides::default();
    let commands = build_commands_on(false, true);
    let command = commands
        .iter()
        .find(|command| command.id == "app.always-on-top")
        .unwrap();
    assert!(command.default_chords.is_empty());
    let detail = |always_on_top: bool| {
        build_action_results_of(
            ActionInput {
                always_on_top,
                ..no_session(&keybindings)
            },
            &commands,
        )
        .into_iter()
        .find(|result| result.item.id == "keymap:app.always-on-top")
        .unwrap()
        .item
        .detail
    };
    assert_eq!(detail(false), "Application");
    assert_eq!(detail(true), "Application · On for this window");
}

// What the tab in front lets the actions do (the `active…` values of the dialog).

#[test]
fn reads_what_the_tab_in_front_can_take() {
    assert_eq!(ActiveSession::of(None), ActiveSession::default());
    let ssh = TerminalTab {
        conn_id: Some("c1".into()),
        ..tab("a", "web-01")
    };
    let active = ActiveSession::of(Some(&ssh));
    assert!(active.connected && active.files && !active.supports_break);
    assert_eq!(active.line, LineState::Ready);
    assert_eq!(active.special_keys, Some(SpecialKeys::Terminal));
    assert!(!active.editor);
    // A server that offers no SFTP has no files to browse.
    assert!(
        !ActiveSession::of(Some(&TerminalTab {
            sftp_available: Some(false),
            ..ssh.clone()
        }))
        .files
    );
    // A local session's files are this computer's, whether or not its shell still runs.
    let local = TerminalTab {
        status: TabStatus::Closed,
        ..TerminalTab::fresh(
            "l",
            "",
            "bash",
            Some(SessionProfile::Local(LocalProfile::default())),
        )
    };
    let active = ActiveSession::of(Some(&local));
    assert!(active.files && !active.connected);
    assert_eq!(active.line, LineState::None);
    assert_eq!(active.special_keys, None);
    // Telnet takes BREAK and text files once it is attached.
    let telnet = |status: TabStatus| TerminalTab {
        status,
        ..TerminalTab::fresh(
            "t",
            "",
            "sw1",
            Some(SessionProfile::Telnet(TelnetProfile {
                profile_id: None,
                host: "sw1".into(),
                port: 23,
            })),
        )
    };
    let active = ActiveSession::of(Some(&telnet(TabStatus::Connected)));
    assert!(active.supports_break && !active.files);
    assert_eq!(active.line, LineState::Ready);
    assert_eq!(
        ActiveSession::of(Some(&telnet(TabStatus::Connecting))).line,
        LineState::Waiting
    );
}

// What the lines are made of.

#[test]
fn describes_tabs_hosts_and_their_folders() {
    let catalog = Catalog {
        tabs: vec![tab("tab-1", "web-01")],
        active_id: Some("tab-1"),
        ssh_hosts: vec![SshHostEntry {
            resolved: muxus_core::api::ResolvedHostSettings {
                hostname: "web-01.prod.internal".into(),
                user: Some("deploy".into()),
                port: 22,
                ..Default::default()
            },
            metadata: Some(HostMetadata {
                profile_id: "ssh:web-01".into(),
                group: Some("Production/Web".into()),
                connect_count: 200,
                last_connected_at: Some(days_ago(3)),
                ..Default::default()
            }),
            ..ssh_host("web-01", None)
        }],
        ..Default::default()
    };
    let results = catalog.results();
    assert_eq!(results[0].item.label, "web-01");
    assert_eq!(results[0].item.detail, "Connected · SSH · web-01");
    assert_eq!(results[0].kind_label(), "TAB");
    assert_eq!(results[0].item.typed_priority, Some(850));
    assert!(!results[0].item.show_when_empty);
    assert_eq!(results[1].item.id, "host:ssh:web-01");
    assert_eq!(
        results[1].item.detail,
        "Production / Web · deploy@web-01.prod.internal"
    );
    assert!(results[1].item.keywords.contains(&"Web".to_owned()));
    // The host is open: it is not offered before something is typed.
    assert!(!results[1].item.show_when_empty);
    assert_eq!(results[1].item.typed_priority, Some(140));
}

#[test]
fn lists_history_with_plain_snippets_and_ranks_live_logs() {
    let mut live = session("web-01", SessionLogStatus::Active);
    live.snippet = Some("Connecting to \u{1}deploy\u{2}@web <b>x</b>".into());
    live.started_at = "2026-07-25T20:20:00.000Z".into();
    let sessions = [live, session("web-01", SessionLogStatus::Completed)];
    let names = HashSet::new();
    let results = build_query_results(QueryInput {
        ssh_hosts: &[ssh_host("web", None)],
        saved_hosts: &[],
        environment_names: &names,
        history: &sessions,
        history_query: "web",
        direct_target: "web",
    });
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].item.priority, 180);
    assert_eq!(results[1].item.priority, 40);
    assert!(results[0].item.detail.starts_with("web-01 · Jul 25, 2026"));
    assert!(
        results[0]
            .item
            .detail
            .ends_with(" · Connecting to deploy@web x")
    );
}

#[test]
fn disables_commands_without_a_connected_terminal() {
    let results = Catalog {
        disconnected: true,
        commands: vec![command("a", "status", "status\nuptime", true)],
        ..Default::default()
    }
    .results();
    assert_eq!(results[0].item.detail, "Run · status ↵ uptime");
    assert_eq!(
        results[0].secondary(false),
        "Connect a terminal to use this command"
    );
    assert!(!results[0].item.show_when_empty);
}

#[test]
fn summarizes_profiles_and_tunnels() {
    assert_eq!(
        profile_summary(&SessionProfile::Telnet(TelnetProfile {
            profile_id: None,
            host: "sw1".into(),
            port: 23
        })),
        "Telnet · sw1:23"
    );
    assert_eq!(
        profile_summary(&SessionProfile::Local(LocalProfile {
            cwd: Some("/srv".into()),
            ..Default::default()
        })),
        "Local · /srv"
    );
    assert_eq!(one_line("  a \r\n  b\n"), "a ↵ b ↵");
    assert_eq!(basename("/etc/nginx/nginx.conf"), "nginx.conf");
    assert_eq!(basename("/"), "/");
    assert_eq!(folder_detail(Some("Production/EU")), "Production / EU · ");
    assert_eq!(folder_detail(None), "");
}

#[test]
fn asks_a_line_that_still_connects_to_wait() {
    let keybindings = KeybindingOverrides::default();
    let waiting = build_action_results(ActionInput {
        active_line: LineState::Waiting,
        active_break: true,
        ..no_session(&keybindings)
    });
    let entry = waiting
        .iter()
        .find(|result| result.item.id == "keymap:terminal.send-break")
        .expect("send break listed");
    assert_eq!(
        entry.disabled_reason(),
        Some("Wait for the session to connect first")
    );
    assert!(entry.item.types_into_session);
    let sftp = waiting
        .iter()
        .find(|result| result.item.id == "action:sftp")
        .unwrap();
    assert_eq!(
        sftp.disabled_reason(),
        Some("Select a connected SSH session or a local one first")
    );
}
