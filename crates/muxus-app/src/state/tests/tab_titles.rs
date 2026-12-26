//! tests/unit/client/tab-titles.test.ts

use serde_json::json;

use super::fixtures::*;
use crate::model::SessionProfile;
use crate::state::session_actions::duplicate_tab;
use crate::state::tab_state::{TabPatch, TabStatus, TabsState, TerminalTab, WslHome};
use crate::state::tab_titles::{
    address_title, automatic_title, automatic_title_patch, rename_patch, tab_title,
    tab_title_and_folder, tab_title_hint, takes_program_title,
};
use crate::state::workspace_layout::{
    PaneTool, RestoreWorkspaceOptions, restore_workspace, serialize_workspace,
};
use muxus_core::api::SshHostEntry;

const ADDRESS: &str = "192.0.2.10:30013";

fn console() -> SessionProfile {
    profile(json!({"kind": "telnet", "host": "192.0.2.10", "port": 30013}))
}

fn rename(state: &mut TabsState, id: &str, name: &str) {
    if let Some(patch) = rename_patch(tab(state, id), name) {
        state.update(id, patch);
    }
}

fn program_title(state: &mut TabsState, id: &str, title: &str) {
    state.update(
        id,
        TabPatch {
            program_title: Some(Some(title.to_owned())),
            ..TabPatch::default()
        },
    );
}

/// `web-02`, connected, in /var/log.
fn web() -> TerminalTab {
    let mut tab = TerminalTab::fresh("tab-web", "pane-test", "web-02", Some(ssh("web-02")));
    tab.status = TabStatus::Connected;
    tab.terminal_cwd = Some("/var/log".into());
    tab
}

// describe: what a tab is called with its folder

#[test]
fn names_the_folder_of_a_running_terminal() {
    assert_eq!(tab_title_and_folder(&web()), "web-02 · /var/log");
    let mut nowhere = web();
    nowhere.terminal_cwd = None;
    assert_eq!(tab_title_and_folder(&nowhere), "web-02");
    // What a dropped terminal or a file browser pane remembers is no place to type.
    let mut closed = web();
    closed.status = TabStatus::Closed;
    assert_eq!(tab_title_and_folder(&closed), "web-02");
    let mut files = web();
    files.auto_title = Some("web-02".into());
    files.tool = Some(PaneTool::Files);
    assert_eq!(tab_title_and_folder(&files), "web-02");
}

#[test]
fn does_not_repeat_a_folder_the_name_has_already() {
    let mut vim = web();
    vim.program_title = Some("vim /var/log/syslog".into());
    assert_eq!(tab_title_and_folder(&vim), "vim /var/log/syslog · web-02");
}

#[test]
fn writes_a_folder_in_wsl_the_way_linux_does() {
    let mut ubuntu = web();
    ubuntu.title = "Ubuntu".into();
    ubuntu.wsl = Some(WslHome {
        distribution: "Ubuntu".into(),
        home: String::new(),
    });
    ubuntu.terminal_cwd = Some("C:\\Users\\me".into());
    assert_eq!(tab_title_and_folder(&ubuntu), "Ubuntu · /mnt/c/Users/me");
}

// describe: what a tab is called

#[test]
fn is_the_name_the_far_end_gave_it_in_place_of_the_address() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    assert_eq!(tab_title(tab(&state, &id)), ADDRESS);
    assert_eq!(tab_title_hint(tab(&state, &id)), ADDRESS);
    program_title(&mut state, &id, "R3");
    assert_eq!(tab_title(tab(&state, &id)), "R3");
    assert_eq!(tab_title_hint(tab(&state, &id)), format!("R3 · {ADDRESS}"));
    // The name it has for good, which history and workspaces keep, stays the address.
    assert_eq!(tab(&state, &id).title, ADDRESS);
}

#[test]
fn is_the_name_the_person_gave_it_until_they_take_that_away() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    program_title(&mut state, &id, "R3");
    rename(&mut state, &id, "  Edge router ");
    assert_eq!(tab_title(tab(&state, &id)), "Edge router");
    program_title(&mut state, &id, "R4");
    assert_eq!(tab_title(tab(&state, &id)), "Edge router");
    rename(&mut state, &id, "Edge");
    assert_eq!(automatic_title(tab(&state, &id)), ADDRESS);
    rename(&mut state, &id, "");
    assert_eq!(tab_title(tab(&state, &id)), "R4");
    assert_eq!(tab(&state, &id).title, ADDRESS);
    assert_eq!(tab(&state, &id).auto_title, None);
}

#[test]
fn stays_automatic_when_the_name_is_left_as_it_was_or_was_never_there_to_take_away() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    program_title(&mut state, &id, "R3");
    assert_eq!(rename_patch(tab(&state, &id), "R3"), None);
    assert_eq!(rename_patch(tab(&state, &id), ""), None);
}

#[test]
fn can_be_the_address_by_the_persons_choice() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    program_title(&mut state, &id, "R3");
    rename(&mut state, &id, ADDRESS);
    assert_eq!(tab_title(tab(&state, &id)), ADDRESS);
}

#[test]
fn takes_a_new_name_of_muxuss_own_behind_the_one_the_person_gave() {
    let mut plain = TerminalTab::fresh("a", "pane-test", "old", None);
    assert_eq!(
        automatic_title_patch(&plain, "new"),
        TabPatch {
            title: Some("new".into()),
            ..TabPatch::default()
        }
    );
    plain.title = "mine".into();
    plain.auto_title = Some("old".into());
    assert_eq!(
        automatic_title_patch(&plain, "new"),
        TabPatch {
            auto_title: Some(Some("new".into())),
            ..TabPatch::default()
        }
    );
}

#[test]
fn goes_with_a_duplicate_and_not_with_what_replaces_an_empty_tab() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    rename(&mut state, &id, "Edge");
    duplicate_tab(&mut state, &id, None);
    let copy = state.tabs.last().expect("the copy");
    assert_eq!(copy.title, "Edge");
    assert_eq!(copy.auto_title.as_deref(), Some(ADDRESS));

    let empty = state.open_empty();
    rename(&mut state, &empty, "Later");
    state.replace_empty(&empty, console(), ADDRESS);
    assert_eq!(tab(&state, &empty).title, ADDRESS);
    assert_eq!(tab(&state, &empty).auto_title, None);
}

#[test]
fn is_kept_in_a_workspace_but_for_the_name_the_far_end_gave() {
    let mut state = store();
    let id = state.open(console(), ADDRESS);
    program_title(&mut state, &id, "R3");
    let save = |state: &TabsState| {
        reread(&serialize_workspace(
            &state.root,
            &persistable(state),
            "pane-test",
            None,
        ))
    };
    assert!(
        !serde_json::to_string(&save(&state))
            .expect("JSON")
            .contains("R3")
    );
    let restored = restore_workspace(&save(&state), RestoreWorkspaceOptions::default())
        .expect("the workspace");
    assert_eq!(restored.tabs[0].title, ADDRESS);
    rename(&mut state, &id, "Edge");
    // `title` is what shows, also to a Muxus that knows no `autoTitle`.
    let restored = restore_workspace(&save(&state), RestoreWorkspaceOptions::default())
        .expect("the workspace");
    assert_eq!(restored.tabs[0].title, "Edge");
    assert_eq!(restored.tabs[0].auto_title.as_deref(), Some(ADDRESS));
}

// describe: the tabs that take a name from the far end

/// The hosts of the OpenSSH configuration: one, with the alias `edge-router`.
fn hosts() -> Vec<SshHostEntry> {
    let mut host = crate::model::demo::demo_catalog()
        .ssh
        .hosts
        .first()
        .cloned()
        .expect("a host of the demo");
    host.alias = "edge-router".into();
    host.aliases = vec!["edge-router".into()];
    vec![host]
}

fn takes(profile: SessionProfile, title: &str, hosts: Option<&[SshHostEntry]>) -> bool {
    let tab = TerminalTab::fresh("tab", "pane-test", title, Some(profile));
    takes_program_title(&tab, hosts)
}

#[test]
fn are_the_ones_opened_by_their_address() {
    let hosts = hosts();
    let hosts = Some(hosts.as_slice());
    assert!(takes(console(), ADDRESS, hosts));
    assert!(takes(
        profile(json!({"kind": "telnet", "host": "switch-01", "port": 23})),
        "switch-01",
        hosts
    ));
    assert!(takes(
        profile(json!({"kind": "telnet", "host": "2001:db8::1", "port": 2001})),
        "[2001:db8::1]:2001",
        hosts
    ));
    assert!(takes(ssh("admin@192.0.2.1"), "admin@192.0.2.1", hosts));
}

#[test]
fn are_none_that_have_a_name() {
    let hosts = hosts();
    let hosts = Some(hosts.as_slice());
    assert!(!takes(
        profile(
            json!({"kind": "telnet", "host": "192.0.2.10", "port": 30013, "profileId": "saved-1"})
        ),
        ADDRESS,
        hosts
    ));
    assert!(!takes(
        console(),
        "Renamed before Muxus told names apart",
        hosts
    ));
    assert!(!takes(ssh("edge-router"), "edge-router", hosts));
    assert!(!takes(local(), "Local", hosts));
}

#[test]
#[ignore = "needs the rex/tmux environment target in muxus_core"]
fn are_none_of_a_rex_or_tmux_session_whose_server_tells_the_titles() {
    let hosts = hosts();
    assert!(!takes(
        profile(json!({
            "kind": "ssh", "target": "192.0.2.1",
            "environment": {"kind": "tmux", "session": "$1"},
        })),
        "192.0.2.1",
        Some(hosts.as_slice())
    ));
}

/// The same rule for an environment this build knows: whatever a session enters on the host
/// names its terminal, the address does not.
#[test]
fn are_none_that_enter_something_on_the_host() {
    let hosts = hosts();
    assert!(!takes(
        profile(json!({
            "kind": "ssh", "target": "192.0.2.1",
            "environment": {"kind": "proxmox-lxc", "vmid": 101},
        })),
        "192.0.2.1",
        Some(hosts.as_slice())
    ));
}

#[test]
fn wait_for_the_host_list_over_ssh_where_the_target_may_be_an_alias() {
    assert!(!takes(ssh("192.0.2.1"), "192.0.2.1", None));
    assert!(takes(
        profile(json!({"kind": "ssh", "target": "192.0.2.1", "useConfig": false})),
        "192.0.2.1",
        None
    ));
}

#[test]
fn are_called_as_links_and_quick_connect_name_them() {
    assert_eq!(
        address_title(&profile(
            json!({"kind": "telnet", "host": "switch-01", "port": 23})
        ))
        .as_deref(),
        Some("switch-01")
    );
    assert_eq!(
        address_title(&ssh("admin@host:2222")).as_deref(),
        Some("admin@host:2222")
    );
}
