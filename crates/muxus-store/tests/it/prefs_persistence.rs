//! Preferences persistence against what the Electron build writes.
//!
//! `fixtures/prefs/rehydrate-cases.json` was produced by running the real
//! TypeScript store (`client/src/state/prefs.ts` with zustand's `persist`)
//! over each stored `muxus-prefs` value and recording what it wrote back.

use muxus_store::prefs::appearance::{DarkTheme, LightTheme};
use muxus_store::prefs::hosts_table_sort::{HostsTableColumn, HostsTableSort};
use muxus_store::prefs::monitor::{
    MonitorColumn, MonitorSort, MonitorSortKey, PREVIOUS_DEFAULT_MONITOR_COLUMNS,
};
use muxus_store::prefs::state::{
    EffectiveThemeMode, FileBrowserPosition, FileBrowserView, FileOpenGesture, HostsTabView,
    KeptTabCloseAction, MacOptionAsMeta, MiddleClickAction, NewTerminalKind, RexOpenLinks,
    SidebarHostGrouping, SidebarHostView, SidebarPosition, SourceControlHostChoice, ThemeMode,
    WorkloadGrouping, WslHostPlacement,
};
use muxus_store::prefs::{
    ClientStateFile, PREFS_STORAGE_NAME, PrefsDocument, PrefsState, PrefsStore, default_state_map,
};
use serde_json::{Value, json};

#[derive(serde::Deserialize)]
struct Case {
    name: String,
    stored: Option<String>,
    written: Vec<String>,
}

fn cases() -> Vec<Case> {
    serde_json::from_str(include_str!("../fixtures/prefs/rehydrate-cases.json")).unwrap()
}

/// What the Rust store would write after rehydrating `stored`: the migrated
/// copy, or (for cases the fixture forced a save on) the merged state.
fn rust_write(stored: Option<&str>) -> (String, bool) {
    let rehydration = PrefsDocument::rehydrate(stored);
    (
        rehydration.document.to_envelope_json(),
        rehydration.migrated,
    )
}

#[test]
fn rehydrates_every_stored_shape_byte_for_byte() {
    for case in cases() {
        let stored = case.stored.as_deref().filter(|text| !text.is_empty());
        let (written, _) = rust_write(stored);
        assert_eq!(case.written.len(), 1, "{}", case.name);
        if written != case.written[0] {
            let ours: Value = serde_json::from_str(&written).unwrap();
            let theirs: Value = serde_json::from_str(&case.written[0]).unwrap();
            assert_eq!(ours, theirs, "{}: semantic difference", case.name);
            panic!(
                "{}: same JSON, different bytes\nours:   {written}\ntheirs: {}",
                case.name, case.written[0]
            );
        }
    }
}

#[test]
fn writes_back_exactly_when_zustand_migrates() {
    for case in cases() {
        let stored = case.stored.as_deref().filter(|text| !text.is_empty());
        let (_, migrated) = rust_write(stored);
        let expected = !matches!(
            case.name.as_str(),
            "current-v23-unvalidated" | "versionless" | "not-json" | "empty"
        );
        assert_eq!(migrated, expected, "{}", case.name);
    }
}

#[test]
fn defaults_match_the_typescript_store() {
    let empty = cases()
        .into_iter()
        .find(|case| case.name == "empty")
        .unwrap();
    assert_eq!(
        PrefsDocument::default().to_envelope_json(),
        empty.written[0]
    );
    let state: Value = serde_json::from_str::<Value>(&empty.written[0]).unwrap()["state"].clone();
    assert_eq!(Value::Object(default_state_map()), state);
    // Every modeled key serializes under the name the macro matches on.
    let keys: Vec<String> = PrefsState::default()
        .to_json_map()
        .keys()
        .cloned()
        .collect();
    assert_eq!(
        keys,
        PrefsState::KEYS
            .iter()
            .map(|key| key.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(PrefsDocument::default().prefs(), PrefsState::default());
}

#[test]
fn keeps_unvalidated_values_of_a_current_snapshot() {
    let case = cases()
        .into_iter()
        .find(|case| case.name == "current-v23-unvalidated")
        .unwrap();
    let rehydration = PrefsDocument::rehydrate(case.stored.as_deref());
    assert!(!rehydration.migrated);
    let state = rehydration.document.state_map();
    // Stored as is; the typed view falls back where the type is wrong.
    assert_eq!(state["monoFontSize"], json!("16"));
    // Only the appearance is checked on the way in: an unknown mode and a theme of the
    // other mode keep the live value, and the Dark theme's earlier name is read.
    assert_eq!(state["themeMode"], json!("os"));
    assert_eq!(state["lightTheme"], json!("light"));
    assert_eq!(state["darkTheme"], json!("dark"));
    // Nothing is migrated at the current version, so a copy of the columns that were
    // once the default stays a choice.
    assert_eq!(
        state["monitorColumns"],
        json!(PREVIOUS_DEFAULT_MONITOR_COLUMNS)
    );
    let prefs = rehydration.document.prefs();
    assert_eq!(prefs.theme_mode, ThemeMode::Os);
    assert_eq!(prefs.mono_font_size, 14.0);
    assert_eq!(prefs.font_family, "Iosevka");
    assert_eq!(prefs.monitor_columns.len(), 8);
    assert_eq!(prefs.extra.get("extra"), Some(&json!(1)));
    // The keys v0.18.0 dropped are unknown ones now: kept where they are, read by nothing.
    assert_eq!(
        prefs.extra.get("fileBrowserPosition"),
        Some(&json!("sidebar"))
    );
    assert_eq!(prefs.extra.get("sftpPanelWidth"), Some(&json!(420)));
    assert_eq!(prefs.file_browser_position, FileBrowserPosition::Pane);
    let mut document = rehydration.document;
    let mut changed = prefs.clone();
    changed.file_browser_position = FileBrowserPosition::Sidebar;
    changed.sftp_panel_width = 512.0;
    assert!(!document.update(&changed), "neither is stored any more");
}

#[test]
fn reads_every_key_of_v0_18_0_into_its_type() {
    let case = cases()
        .into_iter()
        .find(|case| case.name == "v22-chosen-values")
        .unwrap();
    let prefs = PrefsDocument::rehydrate(case.stored.as_deref())
        .document
        .prefs();
    assert_eq!(prefs.light_theme, LightTheme::Latte);
    assert_eq!(prefs.dark_theme, DarkTheme::Nord);
    assert_eq!(
        prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
        "catppuccin-latte"
    );
    assert_eq!(
        prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
        "dracula"
    );
    assert_eq!(
        prefs.wsl_host_placement.keys().collect::<Vec<_>>(),
        ["wsl:Ubuntu", "wsl:Debian"]
    );
    assert_eq!(
        prefs.wsl_host_placement["wsl:Ubuntu"],
        WslHostPlacement {
            group: Some("Lab / WSL".into()),
            sort_order: Some(2.0)
        }
    );
    assert_eq!(prefs.wsl_host_placement["wsl:Debian"].sort_order, Some(1.5));
    assert_eq!(prefs.middle_click_action, MiddleClickAction::None);
    assert!(!prefs.confirm_close_connected);
    assert!(prefs.confirm_disconnect_on_close);
    assert!(!prefs.source_control_enabled);
    assert!(!prefs.source_control_remote);
    assert_eq!(prefs.source_control_refresh_seconds, 60.0);
    assert_eq!(
        prefs.source_control_off_hosts,
        [SourceControlHostChoice {
            key: "ssh:edge".into(),
            label: "edge".into()
        }]
    );
    assert!(prefs.rex_stay_connected);
    assert!(!prefs.confirm_rex_end);
    assert_eq!(prefs.kept_tab_close_action, KeptTabCloseAction::Detach);
    assert_eq!(prefs.new_terminals, NewTerminalKind::Tmux);
    assert_eq!(prefs.rex_open_links, RexOpenLinks::Never);
    assert!(!prefs.group_tabs);
    assert_eq!(prefs.mac_option_as_meta, MacOptionAsMeta::Left);
    assert_eq!(
        prefs.monitor_columns,
        [MonitorColumn::Cpu, MonitorColumn::Uptime]
    );
    assert_eq!(
        prefs.monitor_sort,
        MonitorSort {
            key: MonitorSortKey::Column(MonitorColumn::DiskIo),
            descending: true
        }
    );
    assert_eq!(prefs.monitor_interval_ms, 10_000.0);
    assert_eq!(prefs.monitor_kept_hosts, ["ssh:edge"]);
    assert!(prefs.sidebar_collapsed);
    assert!(prefs.sidebar_rail_pinned);
    assert_eq!(prefs.sidebar_host_view, SidebarHostView::Scope);
    assert_eq!(prefs.sidebar_host_grouping, SidebarHostGrouping::Kind);
    assert_eq!(prefs.hosts_tab_view, HostsTabView::Table);
    assert_eq!(
        prefs.hosts_tab_sort,
        HostsTableSort {
            column: Some(HostsTableColumn::LastUsed),
            descending: true
        }
    );
    assert_eq!(prefs.file_browser_view, FileBrowserView::LargeIcons);
    assert_eq!(
        prefs.file_browser_open_gesture,
        FileOpenGesture::DoubleClick
    );
    assert!(prefs.file_browser_local_side);
    assert_eq!(prefs.workload_grouping, WorkloadGrouping::Tool);
    assert!(!prefs.sr_language_server);
    assert!(prefs.extra.is_empty());

    // A value that cannot be read leaves its default.
    let malformed = cases()
        .into_iter()
        .find(|case| case.name == "v22-malformed-values")
        .unwrap();
    let rehydration = PrefsDocument::rehydrate(malformed.stored.as_deref());
    let mut expected = PrefsState {
        mono_font_size: 16.0,
        ..PrefsState::default()
    };
    // Two switches the migration does not check: the stored text stays, the default is read.
    assert_eq!(
        rehydration.document.state_map()["middleClickAction"],
        json!("menu")
    );
    assert_eq!(rehydration.document.state_map()["groupTabs"], json!("yes"));
    expected.extra = rehydration.document.prefs().extra;
    assert!(expected.extra.is_empty());
    assert_eq!(rehydration.document.prefs(), expected);
}

#[test]
fn updates_rewrite_only_changed_fields() {
    let case = cases()
        .into_iter()
        .find(|case| case.name == "current-v23-unvalidated")
        .unwrap();
    let mut document = PrefsDocument::rehydrate(case.stored.as_deref()).document;
    let mut prefs = document.prefs();
    assert!(
        !document.update(&prefs),
        "an unchanged value writes nothing"
    );
    prefs.sidebar_position = SidebarPosition::Right;
    prefs.extra.insert("added".into(), json!(true));
    prefs.extra.shift_remove("extra");
    assert!(document.update(&prefs));
    let state = document.state_map();
    assert_eq!(state["sidebarPosition"], json!("right"));
    // Values this build cannot read stay untouched.
    assert_eq!(state["monoFontSize"], json!("16"));
    assert!(!state.contains_key("extra"));
    assert_eq!(state.keys().next_back().map(String::as_str), Some("added"));
}

#[test]
fn store_round_trips_through_client_state_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Muxus").join("client-state.json");
    let legacy = cases()
        .into_iter()
        .find(|case| case.name == "legacy-v8")
        .unwrap();
    let mut file = ClientStateFile::empty(&path);
    file.set_item("muxus-last-backup-at", "2026-01-01T00:00:00.000Z");
    file.set_item(PREFS_STORAGE_NAME, legacy.stored.clone().unwrap());
    file.set_item("other-window-key", "kept");
    file.save().unwrap();

    let (mut store, error) = PrefsStore::open(&path);
    assert!(error.is_none());
    // The migrated copy was written back at once, in place.
    let on_disk = ClientStateFile::load(&path);
    assert_eq!(
        on_disk.get_item(PREFS_STORAGE_NAME),
        Some(legacy.written[0].as_str())
    );
    assert_eq!(
        on_disk.items().keys().collect::<Vec<_>>(),
        vec![
            "muxus-last-backup-at",
            PREFS_STORAGE_NAME,
            "other-window-key"
        ]
    );
    assert_eq!(store.last_backup_at(), Some("2026-01-01T00:00:00.000Z"));

    let mut prefs = store.prefs();
    assert_eq!(prefs.light_terminal_scheme, "paper");
    assert_eq!(prefs.dark_terminal_scheme, "nord");
    prefs.mono_font_size = 15.0;
    store.set(&prefs).unwrap();
    let (reopened, _) = PrefsStore::open(&path);
    assert_eq!(reopened.prefs().mono_font_size, 15.0);
    assert_eq!(
        reopened.client_state().get_item("other-window-key"),
        Some("kept")
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.ends_with("}\n") && text.starts_with("{\n  \""));

    // Another writer changes the file; reload takes it without writing.
    let mut other = ClientStateFile::load(&path);
    let mut changed: Value =
        serde_json::from_str(other.get_item(PREFS_STORAGE_NAME).unwrap()).unwrap();
    changed["state"]["themeMode"] = json!("dark");
    other.set_item(PREFS_STORAGE_NAME, changed.to_string());
    other.save().unwrap();
    assert!(store.reload().is_none());
    assert_eq!(store.prefs().theme_mode, ThemeMode::Dark);
}

#[test]
fn unreadable_files_read_as_empty_and_defaults_apply() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("client-state.json");
    std::fs::write(&path, "[1,2,3]").unwrap();
    let (store, error) = PrefsStore::open(&path);
    assert!(error.is_none());
    assert_eq!(store.prefs(), PrefsState::default());
    assert!(store.client_state().items().is_empty());
}
