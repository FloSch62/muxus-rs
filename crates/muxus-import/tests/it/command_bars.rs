//! Port of `tests/unit/client/command-button-import.test.ts`, and the review of a
//! file with button bars and local-shell sessions (`SessionImportDialog.tsx`).

use muxus_core::api::OpenSshMetadataPatch;
use muxus_core::preferences::{
    CommandButton, CommandButtonGroup, LocalShellProfileConfig, MAX_COMMAND_BUTTON_GROUPS,
    MAX_COMMAND_BUTTONS, default_command_group,
};
use muxus_import::review::{ImportVendor, command_bar_details, command_bar_notes};
use muxus_import::{
    CommandBarMerge, ConflictStrategy, ExistingHosts, ImportReview, ImportedCommandBar,
    ImportedCommandButton, ImportedSession, ImportedSshStorage, RestoreStep,
    imported_command_bar_group, imported_command_button_id, merge_imported_command_bars,
    merge_imported_local_shell_profiles,
};
// The store reads what a merge wrote, as the app does on its next start.
use muxus_store::prefs::command_buttons::normalize_command_buttons;

fn bar(id: &str, name: &str, commands: &[&str], is_default: bool) -> ImportedCommandBar {
    ImportedCommandBar {
        id: id.to_owned(),
        name: name.to_owned(),
        is_default: is_default.then_some(true),
        buttons: commands
            .iter()
            .map(|command| ImportedCommandButton {
                label: (*command).to_owned(),
                command: (*command).to_owned(),
                send_enter: true,
                warnings: Vec::new(),
            })
            .collect(),
        skipped: Vec::new(),
    }
}

fn command_button(id: &str, label: &str, command: &str, group_id: Option<&str>) -> CommandButton {
    CommandButton {
        id: id.to_owned(),
        label: label.to_owned(),
        command: command.to_owned(),
        send_enter: true,
        group_id: group_id.map(str::to_owned),
        color: None,
        secret_id: None,
        shortcut: None,
    }
}

fn imported(bar_id: &str, index: usize, command: &str, group_id: Option<&str>) -> CommandButton {
    command_button(
        &format!("{bar_id}/button-{index}"),
        command,
        command,
        group_id,
    )
}

fn mine() -> CommandButton {
    command_button("mine", "Mine", "uptime", None)
}

fn group(id: &str, name: &str) -> CommandButtonGroup {
    CommandButtonGroup {
        id: id.to_owned(),
        name: name.to_owned(),
    }
}

fn only_default() -> Vec<CommandButtonGroup> {
    vec![default_command_group()]
}

fn merge(
    groups: &[CommandButtonGroup],
    buttons: &[CommandButton],
    bars: &[ImportedCommandBar],
    conflicts: ConflictStrategy,
) -> CommandBarMerge {
    merge_imported_command_bars(groups, buttons, bars, conflicts, "SecureCRT")
}

#[test]
fn fills_an_empty_default_group_with_the_source_default_bar() {
    let default_bar = bar("bar-d", "Default", &["show version"], true);
    let merged = merge(
        &only_default(),
        &[],
        &[
            default_bar.clone(),
            bar("bar-j", "Junos", &["show bgp summary"], false),
        ],
        ConflictStrategy::Keep,
    );

    assert_eq!(
        merged.command_button_groups,
        [default_command_group(), group("bar-j", "Junos")]
    );
    assert_eq!(
        merged.command_buttons,
        [
            imported("bar-d", 0, "show version", None),
            imported("bar-j", 0, "show bgp summary", Some("bar-j")),
        ]
    );
    assert_eq!((merged.added, merged.replaced, merged.kept), (2, 0, 0));
    assert_eq!(
        imported_command_bar_group(
            &default_bar,
            &merged.command_button_groups,
            &merged.command_buttons
        ),
        Some("default")
    );
    assert_eq!(
        imported_command_button_id(&default_bar, 3),
        "bar-d/button-3"
    );
}

#[test]
fn gives_the_default_bar_its_own_renamed_group_when_default_has_the_users_buttons() {
    let merged = merge(
        &only_default(),
        &[mine()],
        &[bar("bar-d", "Default", &["show version"], true)],
        ConflictStrategy::Keep,
    );

    assert_eq!(
        merged.command_button_groups,
        [
            default_command_group(),
            group("bar-d", "Default (SecureCRT)")
        ]
    );
    assert_eq!(
        merged.command_buttons,
        [mine(), imported("bar-d", 0, "show version", Some("bar-d"))]
    );
}

#[test]
fn keeps_or_replaces_a_default_bar_imported_before_leaving_buttons_added_since() {
    let default_bar = [bar("bar-d", "Default", &["new"], true)];
    let buttons = [imported("bar-d", 0, "old", None), mine()];

    let kept = merge(
        &only_default(),
        &buttons,
        &default_bar,
        ConflictStrategy::Keep,
    );
    assert_eq!(kept.command_buttons, buttons);
    assert_eq!(kept.kept, 1);

    let replaced = merge(
        &only_default(),
        &buttons,
        &default_bar,
        ConflictStrategy::Replace,
    );
    assert_eq!(replaced.command_button_groups, only_default());
    assert_eq!(
        replaced.command_buttons,
        [mine(), imported("bar-d", 0, "new", None)]
    );
    assert_eq!(replaced.replaced, 1);
}

#[test]
fn imports_buttons_unbound_and_leaves_the_users_shortcuts_in_place() {
    let bound = CommandButton {
        shortcut: Some("Ctrl+Alt+KeyU".to_owned()),
        ..mine()
    };
    let merged = merge(
        &only_default(),
        std::slice::from_ref(&bound),
        &[bar("bar-d", "Default", &["show version"], true)],
        ConflictStrategy::Replace,
    );

    assert_eq!(
        merged.command_buttons,
        [bound, imported("bar-d", 0, "show version", Some("bar-d"))]
    );
    let stored = serde_json::to_value(&merged.command_buttons).expect("JSON");
    assert_eq!(
        normalize_command_buttons(&stored, &merged.command_button_groups),
        Some(merged.command_buttons)
    );
}

#[test]
fn keeps_or_replaces_a_bar_imported_as_its_own_group_without_touching_other_groups() {
    let groups = [default_command_group(), group("bar-a", "Renamed by user")];
    let buttons = [
        mine(),
        command_button("legacy", "old", "old", Some("bar-a")),
    ];
    let incoming = [bar("bar-a", "Junos", &["new"], false)];

    let kept = merge(&groups, &buttons, &incoming, ConflictStrategy::Keep);
    assert_eq!(kept.command_button_groups, groups);
    assert_eq!(kept.command_buttons, buttons);
    assert_eq!(kept.kept, 1);

    let replaced = merge(&groups, &buttons, &incoming, ConflictStrategy::Replace);
    assert_eq!(replaced.command_button_groups, groups);
    assert_eq!(
        replaced.command_buttons,
        [mine(), imported("bar-a", 0, "new", Some("bar-a"))]
    );
    assert_eq!(replaced.replaced, 1);
}

#[test]
fn gives_a_reimported_bar_new_ids_when_a_button_of_the_earlier_import_was_moved_away() {
    let groups = [default_command_group(), group("ops", "Ops")];
    // The bar's group was deleted after its first button was moved to Ops.
    let moved = imported("bar-j", 0, "show bgp summary", Some("ops"));
    let merged = merge(
        &groups,
        std::slice::from_ref(&moved),
        &[bar(
            "bar-j",
            "Junos",
            &["show bgp summary", "show route"],
            false,
        )],
        ConflictStrategy::Keep,
    );

    assert_eq!(
        merged.command_buttons,
        [
            moved,
            CommandButton {
                id: "bar-j/button-0-2".to_owned(),
                ..imported("bar-j", 0, "show bgp summary", Some("bar-j"))
            },
            imported("bar-j", 1, "show route", Some("bar-j")),
        ]
    );
    assert_eq!((merged.added, merged.kept), (1, 0));

    let replaced = merge(
        &merged.command_button_groups,
        &merged.command_buttons,
        &[bar("bar-j", "Junos", &["show version"], false)],
        ConflictStrategy::Replace,
    );
    assert_eq!(
        replaced.command_buttons,
        [imported("bar-j", 0, "show version", Some("bar-j"))]
    );
}

#[test]
fn renames_other_clashing_groups_and_reports_bars_that_were_never_imported() {
    let mut groups = only_default();
    groups.push(group("g", "Junos"));
    let merged = merge(
        &groups,
        &[],
        &[bar("bar-j", "Junos", &["a"], false)],
        ConflictStrategy::Keep,
    );
    assert_eq!(
        merged.command_button_groups.last(),
        Some(&group("bar-j", "Junos (SecureCRT)"))
    );
    assert_eq!(
        imported_command_bar_group(&bar("bar-x", "X", &[], false), &only_default(), &[]),
        None
    );
}

#[test]
fn stops_at_the_group_and_button_limits_and_reports_what_was_dropped() {
    let full_groups: Vec<CommandButtonGroup> = (0..MAX_COMMAND_BUTTON_GROUPS)
        .map(|index| {
            if index == 0 {
                default_command_group()
            } else {
                group(&format!("g{index}"), &format!("Group {index}"))
            }
        })
        .collect();
    let no_room = merge(
        &full_groups,
        &[],
        &[bar("bar-x", "X", &["a", "b"], false)],
        ConflictStrategy::Keep,
    );
    assert_eq!(
        (no_room.added, no_room.dropped_bars, no_room.dropped_buttons),
        (0, 1, 2)
    );
    assert_eq!(
        no_room.dropped_warning().as_deref(),
        Some("2 imported commands did not fit within the command button limits.")
    );
    assert_eq!(no_room.summary(), None);

    let almost_full: Vec<CommandButton> = (0..MAX_COMMAND_BUTTONS - 1)
        .map(|index| command_button(&format!("b{index}"), "", "x", Some("g1")))
        .collect();
    let mut groups = only_default();
    groups.push(group("g1", "G"));
    let one_slot = merge(
        &groups,
        &almost_full,
        &[bar("bar-y", "Y", &["a", "b", "c"], false)],
        ConflictStrategy::Keep,
    );
    assert_eq!(one_slot.command_buttons.len(), MAX_COMMAND_BUTTONS);
    assert_eq!(one_slot.dropped_buttons, 2);
    assert_eq!(one_slot.summary().as_deref(), Some("1 button group"));
}

fn shell(id: &str, name: &str) -> LocalShellProfileConfig {
    LocalShellProfileConfig {
        id: id.to_owned(),
        name: name.to_owned(),
        ..LocalShellProfileConfig::default()
    }
}

#[test]
fn imported_local_shells_are_added_and_existing_ones_kept_or_replaced_in_place() {
    let current = [shell("a", "A"), shell("b", "B")];
    let incoming = [shell("b", "B again"), shell("c", "C")];

    let kept = merge_imported_local_shell_profiles(&current, &incoming, ConflictStrategy::Keep);
    assert_eq!(
        kept.profiles,
        [shell("a", "A"), shell("b", "B"), shell("c", "C")]
    );
    assert_eq!((kept.added, kept.replaced, kept.kept), (1, 0, 1));

    let replaced =
        merge_imported_local_shell_profiles(&current, &incoming, ConflictStrategy::Replace);
    assert_eq!(
        replaced.profiles,
        [shell("a", "A"), shell("b", "B again"), shell("c", "C")]
    );
    assert_eq!(
        (replaced.added, replaced.replaced, replaced.kept),
        (1, 1, 0)
    );
}

const EXPORT: &str = r#"<VanDyke>
  <key name="Sessions">
    <key name="Edge">
      <key name="PE1">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">SSH2</string>
        <string name="Hostname">pe1.example.test</string>
        <string name="User Button Bar Name">Junos</string>
      </key>
      <key name="Looking glass">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Telnet</string>
        <string name="Hostname">lg.example.test</string>
        <string name="User Button Bar Name">Tools</string>
      </key>
      <key name="Bash">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Local Shell</string>
        <string name="Shell Path">/bin/bash</string>
        <string name="Shell Arguments">-l</string>
        <string name="Local Shell Initial Folder">/srv</string>
      </key>
    </key>
  </key>
  <key name="ButtonBarV5">
    <array name="Default"><string>SEND,uptime\r,uptime,,,0,1,</string></array>
    <array name="Junos">
      <string>SEND,show version\r,version,,,0,1,</string>
      <string>SEND,ena\pble\r,,,,0,1,</string>
      <string>MENU_PRINT,,Print,,,0,0,</string>
    </array>
    <array name="Tools"><string>SEND,date\r,date,,,0,1,</string></array>
  </key>
</VanDyke>"#;

/// The command button group a metadata patch sets.
fn group_of(metadata: &OpenSshMetadataPatch) -> Option<String> {
    metadata.command_button_group.as_update().flatten().cloned()
}

fn review() -> ImportReview {
    ImportReview::from_content(ImportVendor::SecureCrt, EXPORT, "export.xml").expect("review")
}

#[test]
fn a_review_lists_local_shells_telnet_hosts_and_button_bars() {
    use muxus_import::review::{searchable_session_values, session_details, session_kind_label};

    let review = review();
    let labels: Vec<Option<&str>> = review.sessions().iter().map(session_kind_label).collect();
    assert_eq!(labels, [None, Some("Telnet"), Some("Local shell")]);
    assert_eq!(session_details(&review.sessions()[1]), "lg.example.test:23");
    assert_eq!(
        session_details(&review.sessions()[2]),
        "/bin/bash -l · starts in /srv"
    );
    assert_eq!(
        searchable_session_values(&review.sessions()[2]),
        [
            Some("Bash".to_owned()),
            Some("/bin/bash".to_owned()),
            Some("/srv".to_owned()),
            Some("Edge".to_owned()),
            Some("-l".to_owned()),
        ]
    );
    assert_eq!(
        searchable_session_values(&review.sessions()[1])[1].as_deref(),
        Some("TELNET")
    );
    // Only SSH hosts ask where they are stored.
    assert!(review.has_ssh_hosts());

    let bars = review.command_bars();
    assert_eq!(bars.len(), 3);
    assert_eq!(command_bar_details(&bars[0]), "1 command");
    assert_eq!(
        command_bar_details(&bars[1]),
        "2 commands · 1 skipped · 1 with notes"
    );
    assert_eq!(
        command_bar_notes(&bars[1]),
        [
            "Print: Menu function MENU_PRINT has no Muxus equivalent",
            "Button: One-second pauses (\\p) were removed",
        ]
    );
    assert_eq!(review.import_label(), "Import 3 sessions and 3 button bars");
    assert_eq!(
        ImportVendor::SecureCrt.conflict_label(),
        "When Muxus already has a matching host or button group from SecureCRT"
    );
}

#[test]
fn the_import_label_names_sessions_button_bars_or_both() {
    let mut review = review();
    let ids: Vec<String> = review
        .sessions()
        .iter()
        .map(|session| session.id().to_owned())
        .collect();
    let bar_ids: Vec<String> = review
        .command_bars()
        .iter()
        .map(|bar| bar.id.clone())
        .collect();
    for id in &ids {
        review.toggle(id);
    }
    assert_eq!(review.import_label(), "Import 3 button bars");
    review.toggle_bar(&bar_ids[0]);
    review.toggle_bar(&bar_ids[1]);
    assert!(!review.is_bar_selected(&bar_ids[0]));
    assert_eq!(review.import_label(), "Import 1 button bar");
    review.toggle_bar(&bar_ids[2]);
    assert_eq!(review.import_label(), "Import 0 sessions");
    assert!(!review.can_import());
    assert_eq!(review.plan(&ExistingHosts::default()), None);
    review.toggle(&ids[0]);
    assert_eq!(review.import_label(), "Import 1 session");
    assert!(review.can_import());
}

#[test]
fn a_plan_stores_button_groups_and_local_shells_and_points_hosts_at_their_groups() {
    let mut review = review();
    review.ssh_storage = ImportedSshStorage::Muxus;
    let existing = ExistingHosts::default().with_prefs(&[], &only_default(), &[]);
    let bars = review.command_bars().to_vec();
    assert!(!review.has_conflicts(&existing));

    let plan = review.plan(&existing).expect("plan");
    let merged = plan.command_bars.as_ref().expect("button groups");
    // SecureCRT's Default bar fills the empty Default group; the others are groups.
    let names: Vec<&str> = merged
        .command_button_groups
        .iter()
        .map(|group| group.name.as_str())
        .collect();
    assert_eq!(names, ["Default", "Junos", "Tools"]);
    assert_eq!(merged.command_buttons.len(), 4);
    assert_eq!(merged.command_buttons[0].group_id, None);
    let groups: Vec<Option<String>> = plan
        .steps
        .iter()
        .map(|step| match step {
            RestoreStep::PutSavedHost { metadata, .. } => group_of(metadata),
            _ => panic!("only saved hosts"),
        })
        .collect();
    assert_eq!(groups, [Some(bars[1].id.clone()), Some(bars[2].id.clone())]);
    let shells = plan.local_shell_profiles.as_ref().expect("local shells");
    assert_eq!(shells.len(), 1);
    assert_eq!(shells[0].name, "Edge/Bash");
    assert_eq!(shells[0].shell, "/bin/bash");
    assert_eq!(shells[0].args, ["-l"]);
    assert_eq!(shells[0].cwd, "/srv");
    assert_eq!(
        (plan.result.added, plan.result.updated, plan.result.skipped),
        (3, 0, 0)
    );
    assert_eq!(plan.summary(), "3 added · 3 button groups");
    assert_eq!(
        ImportVendor::SecureCrt.plan_complete_message(&plan),
        "SecureCRT import complete — 3 added · 3 button groups."
    );

    // A bar that is left out is not a group, so its host names none.
    review.toggle_bar(&bars[2].id);
    let plan = review.plan(&existing).expect("plan");
    let RestoreStep::PutSavedHost { metadata, .. } = &plan.steps[1] else {
        panic!("a saved host");
    };
    assert_eq!(group_of(metadata), None);
}

#[test]
fn a_second_import_keeps_or_replaces_what_the_first_one_stored() {
    let mut review = review();
    let first = review
        .plan(&ExistingHosts::default().with_prefs(&[], &only_default(), &[]))
        .expect("plan");
    let merged = first.command_bars.expect("button groups");
    let shells = first.local_shell_profiles.expect("local shells");
    let existing = ExistingHosts::default().with_prefs(
        &shells,
        &merged.command_button_groups,
        &merged.command_buttons,
    );

    let local = review
        .sessions()
        .iter()
        .find(|session| matches!(session, ImportedSession::Local(_)))
        .expect("a local shell")
        .clone();
    assert!(review.is_conflict(&local, &existing));
    assert_eq!(review.conflicting_count(&existing), 1);
    assert_eq!(review.conflicting_bar_count(&existing), 3);
    assert!(review.has_conflicts(&existing));
    assert_eq!(review.keep_label(&existing), "Keep existing (4)");

    let kept = review.plan(&existing).expect("plan");
    assert_eq!(kept.local_shell_profiles, None);
    assert_eq!(kept.command_bars.as_ref().map(|bars| bars.kept), Some(3));
    assert_eq!(kept.result.skipped, 1);
    assert_eq!(kept.summary(), "2 added · 1 kept");

    review.conflicts = ConflictStrategy::Replace;
    let replaced = review.plan(&existing).expect("plan");
    assert_eq!(replaced.local_shell_profiles, Some(shells));
    let bars = replaced.command_bars.as_ref().expect("button groups");
    assert_eq!((bars.replaced, bars.added), (3, 0));
    assert_eq!(bars.command_buttons, merged.command_buttons);
    assert_eq!(replaced.summary(), "2 added · 1 replaced · 3 button groups");
}
