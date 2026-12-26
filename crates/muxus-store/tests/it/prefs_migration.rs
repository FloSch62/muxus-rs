//! Port of the persistence parts of `tests/unit/client/prefs.test.ts` and
//! `tests/unit/client/appearance-preferences.test.ts`.

use muxus_store::prefs::appearance::{DarkTheme, LightTheme};

use muxus_store::prefs::builtin_highlight_profiles::{
    builtin_highlight_profiles, builtin_highlight_profiles_json, nokia_srlinux_highlight_profile,
    nokia_sros_highlight_profile,
};
use muxus_store::prefs::hosts_table_sort::DEFAULT_HOSTS_TABLE_SORT;
use muxus_store::prefs::layout::{
    DEFAULT_INACTIVE_PANE_DIM_STRENGTH, DEFAULT_SIDEBAR_WIDTH, MONO_FONT_FALLBACK,
    clamp_inactive_pane_dim_strength, pane_focus_opacity, terminal_font_stack,
};
use muxus_store::prefs::monitor::{
    DEFAULT_MONITOR_COLUMNS, DEFAULT_MONITOR_SORT, MonitorColumn, PREVIOUS_DEFAULT_MONITOR_COLUMNS,
};
use muxus_store::prefs::state::{
    CommandBarPosition, EffectiveThemeMode, FileBrowserView, FileOpenGesture, HostsTabView,
    KeptTabCloseAction, MacOptionAsMeta, MiddleClickAction, NewSshHostStorage, NewTerminalKind,
    RexOpenLinks, SidebarHostGrouping, SidebarHostView, SidebarOpenGesture, SidebarPosition,
    TabNumberVisibility, TerminalFileLinkActivation, ThemeMode, WorkloadGrouping,
    is_local_shell_profile_array, is_source_control_host_list, sanitize_wsl_host_placement,
};
use muxus_store::prefs::{PrefsState, merge_persisted_prefs, migrate_prefs_state};
use serde_json::{Value, json};

fn migrate(state: Value, version: u32) -> Value {
    migrate_prefs_state(&state, f64::from(version))
}

/// `mergePersistedPrefs(persisted, usePrefsStore.getInitialState())`, read back typed.
fn merged(persisted: Value) -> PrefsState {
    PrefsState::from_json_map(&merge_persisted_prefs(
        &persisted,
        &muxus_store::prefs::default_state_map(),
    ))
}

fn ubuntu_profile() -> Value {
    json!({
        "id": "ubuntu",
        "name": "Ubuntu",
        "shell": "wsl.exe",
        "args": ["-d", "Ubuntu"],
        "cwd": "C:\\work",
        "startupCommand": "cd project",
    })
}

fn custom_scheme(id: &str) -> Value {
    json!({
        "id": id,
        "name": format!("{id} name"),
        "colors": {
            "background": "#2e3440", "foreground": "#d8dee9", "cursor": "#d8dee9", "selectionBackground": "#434c5e",
            "black": "#3b4252", "red": "#bf616a", "green": "#a3be8c", "yellow": "#ebcb8b",
            "blue": "#81a1c1", "magenta": "#b48ead", "cyan": "#88c0d0", "white": "#e5e9f0",
            "brightBlack": "#4c566a", "brightRed": "#bf616a", "brightGreen": "#a3be8c", "brightYellow": "#ebcb8b",
            "brightBlue": "#81a1c1", "brightMagenta": "#b48ead", "brightCyan": "#8fbcbb", "brightWhite": "#eceff4"
        }
    })
}

#[test]
fn command_button_groups_preference() {
    let initial = PrefsState::default();
    assert_eq!(
        serde_json::to_value(&initial.command_button_groups).unwrap(),
        json!([{ "id": "default", "name": "Default" }])
    );
    assert_eq!(initial.selected_command_button_group, "default");

    let uptime =
        json!({ "id": "uptime", "label": "Uptime", "command": "uptime", "sendEnter": true });
    // Buttons saved before groups existed stay in the default group.
    assert_eq!(
        migrate(json!({ "commandButtons": [uptime] }), 16),
        json!({ "commandButtons": [uptime] })
    );

    let mut filed = uptime.clone();
    filed["groupId"] = json!("juniper");
    filed["color"] = json!("blue");
    let mut gone = uptime.clone();
    gone["id"] = json!("gone");
    gone["groupId"] = json!("cisco");
    gone["color"] = json!("neon");
    let mut gone_repaired = uptime.clone();
    gone_repaired["id"] = json!("gone");
    assert_eq!(
        migrate(
            json!({
                "commandButtonGroups": [{ "id": "juniper", "name": "Juniper" }, { "id": "juniper", "name": "Twice" }],
                "commandButtons": [filed, gone, { "id": "broken" }],
                "selectedCommandButtonGroup": "cisco",
            }),
            16
        ),
        json!({
            "commandButtonGroups": [{ "id": "default", "name": "Default" }, { "id": "juniper", "name": "Juniper" }],
            "commandButtons": [filed, gone_repaired],
        })
    );
    let kept = migrate(
        json!({ "commandButtonGroups": [{ "id": "juniper", "name": "Juniper" }], "selectedCommandButtonGroup": "juniper" }),
        16,
    );
    assert_eq!(kept["selectedCommandButtonGroup"], json!("juniper"));
}

#[test]
fn command_button_shortcuts_one_button_per_chord() {
    let uptime =
        json!({ "id": "uptime", "label": "Uptime", "command": "uptime", "sendEnter": true });
    let mut bound = uptime.clone();
    bound["shortcut"] = json!("Ctrl+Alt+KeyU");
    let mut again = bound.clone();
    again["id"] = json!("again");
    let mut again_unbound = uptime.clone();
    again_unbound["id"] = json!("again");
    assert_eq!(
        migrate(json!({ "commandButtons": [bound, again] }), 16),
        json!({ "commandButtons": [bound, again_unbound] })
    );
}

#[test]
fn close_tab_on_clean_exit_preference() {
    // Off by default, also for preferences saved before it existed.
    let initial = muxus_store::prefs::default_state_map();
    assert!(!PrefsState::default().close_tab_on_clean_exit);
    let merged = merge_persisted_prefs(&json!({ "confirmCloseConnected": false }), &initial);
    assert_eq!(merged["closeTabOnCleanExit"], json!(false));
    // A stored value that is not a boolean is dropped.
    assert_eq!(
        migrate(json!({ "closeTabOnCleanExit": "yes" }), 17),
        json!({})
    );
    assert_eq!(
        migrate(json!({ "closeTabOnCleanExit": true }), 17),
        json!({ "closeTabOnCleanExit": true })
    );
}

#[test]
fn look_alike_paste_preference() {
    // On by default, also for preferences saved before it existed.
    let initial = muxus_store::prefs::default_state_map();
    assert!(PrefsState::default().paste_warn_lookalikes);
    let merged = merge_persisted_prefs(&json!({ "pasteWarnMultiline": false }), &initial);
    assert_eq!(merged["pasteWarnLookalikes"], json!(true));
}

#[test]
fn program_status_and_environment_preferences() {
    let initial = PrefsState::default();
    assert!(initial.show_program_status);
    assert!(initial.discover_environments);
    assert_eq!(initial.environment_refresh_seconds, 30.0);
    assert_eq!(initial.environments_panel_width, 460.0);
    let kept = json!({
        "showProgramStatus": false,
        "discoverEnvironments": false,
        "environmentRefreshSeconds": 0,
        "environmentsPanelWidth": 340,
    });
    assert_eq!(migrate(kept.clone(), 17), kept);
    assert_eq!(
        migrate(
            json!({
                "showProgramStatus": "no",
                "discoverEnvironments": 1,
                "environmentRefreshSeconds": 45,
                "environmentsPanelWidth": 339,
                "monoFontSize": 16,
            }),
            17
        ),
        json!({ "monoFontSize": 16 })
    );
    for seconds in [0, 15, 30, 60, 120, 300] {
        assert_eq!(
            migrate(json!({ "environmentRefreshSeconds": seconds }), 17),
            json!({ "environmentRefreshSeconds": seconds })
        );
    }
    assert_eq!(
        migrate(json!({ "environmentsPanelWidth": "wide" }), 17),
        json!({})
    );
}

#[test]
fn ssh_keepalive_preference() {
    assert_eq!(PrefsState::default().ssh_keepalive_interval_seconds, 30.0);
    assert_eq!(PrefsState::default().ssh_keepalive_field(), Some(30));
    assert_eq!(
        migrate(json!({ "sshKeepaliveIntervalSeconds": 60 }), 13),
        json!({ "sshKeepaliveIntervalSeconds": 60 })
    );
    assert_eq!(
        migrate(
            json!({ "sshKeepaliveIntervalSeconds": -1, "monoFontSize": 16 }),
            13
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn paste_pacing_preferences() {
    let initial = PrefsState::default();
    assert_eq!(
        (initial.paste_line_delay_ms, initial.paste_char_delay_ms),
        (0.0, 0.0)
    );
    assert_eq!(
        migrate(
            json!({ "pasteLineDelayMs": 250, "pasteCharDelayMs": 5 }),
            17
        ),
        json!({ "pasteLineDelayMs": 250, "pasteCharDelayMs": 5 })
    );
    assert_eq!(
        migrate(
            json!({ "pasteLineDelayMs": 10_001, "pasteCharDelayMs": 1.5, "monoFontSize": 16 }),
            17
        ),
        json!({ "monoFontSize": 16 })
    );
    assert_eq!(
        migrate(
            json!({ "pasteLineDelayMs": "100", "pasteCharDelayMs": -1 }),
            17
        ),
        json!({})
    );
}

#[test]
fn appearance_preference() {
    // New installations follow the system appearance.
    let initial = PrefsState::default();
    assert_eq!(initial.theme_mode, ThemeMode::Os);
    assert_eq!(
        initial.theme_id_for_mode(EffectiveThemeMode::Light),
        "light"
    );
    assert_eq!(initial.theme_id_for_mode(EffectiveThemeMode::Dark), "dark");
    for mode in ["light", "dark"] {
        assert_eq!(
            migrate(json!({ "themeMode": mode }), 0)["themeMode"],
            json!(mode)
        );
    }
    assert_eq!(
        migrate(json!({ "themeMode": "sepia", "monoFontSize": 16 }), 7),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn app_theme_preferences() {
    // Upgrading keeps the original palettes, whatever the appearance was.
    for theme_mode in ["light", "dark", "os"] {
        let saved = json!({ "themeMode": theme_mode, "lightTerminalScheme": "vscode-light", "darkTerminalScheme": "vscode-dark" });
        let prefs = merged(migrate(saved.clone(), 19));
        assert_eq!(
            serde_json::to_value(prefs.theme_mode).unwrap(),
            json!(theme_mode)
        );
        assert_eq!(prefs.light_theme, LightTheme::Light);
        assert_eq!(prefs.dark_theme, DarkTheme::Dark);
        assert_eq!(
            prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
            "vscode-light"
        );
        assert_eq!(
            prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
            "vscode-dark"
        );
        let mut with_theme = saved;
        with_theme["darkTheme"] = json!("nord");
        assert_eq!(migrate(with_theme, 19)["darkTheme"], json!("nord"));
    }

    // The old Cloud and Dark pair is updated only once.
    for dark_theme in ["graphite", "classic", "dark"] {
        let saved = json!({ "themeMode": "light", "lightTheme": "cloud", "darkTheme": dark_theme, "lightTerminalScheme": "paper" });
        assert_eq!(
            migrate(saved.clone(), 20),
            json!({ "themeMode": "light", "lightTheme": "light", "darkTheme": "dark", "lightTerminalScheme": "paper" })
        );
        let mut later = saved;
        later["darkTheme"] = json!("dark");
        assert_eq!(migrate(later.clone(), 21), later);
    }

    // Custom pairs stay, and removed themes are replaced independently.
    let custom = json!({ "darkTheme": "nord", "lightTheme": "cloud" });
    assert_eq!(migrate(custom.clone(), 20), custom);
    assert_eq!(
        migrate(
            json!({ "lightTheme": "latte", "darkTheme": "graphite" }),
            20
        ),
        json!({ "lightTheme": "latte", "darkTheme": "dark" })
    );

    // The original Dark palette stays selected after the rename.
    let restored = merged(json!({ "themeMode": "dark", "darkTheme": "classic" }));
    assert_eq!(restored.dark_theme, DarkTheme::Dark);
    assert_eq!(restored.dark_theme.name(), "Dark");

    // Each mode is remembered independently; wrong-mode or unknown themes are ignored.
    let prefs = json!({ "lightTheme": "linen", "darkTheme": "fjord" });
    assert_eq!(migrate(prefs.clone(), 19), prefs);
    let mut chosen = merged(prefs);
    chosen.light_theme = LightTheme::Cloud;
    assert_eq!(
        (chosen.light_theme, chosen.dark_theme),
        (LightTheme::Cloud, DarkTheme::Fjord)
    );
    let invalid = json!({ "lightTheme": "fjord", "darkTheme": "missing" });
    assert_eq!(migrate(invalid.clone(), 19), json!({}));
    let fallen_back = merged(invalid);
    assert_eq!(
        fallen_back.theme_id_for_mode(EffectiveThemeMode::Light),
        "light"
    );
    assert_eq!(
        fallen_back.theme_id_for_mode(EffectiveThemeMode::Dark),
        "dark"
    );
    // An appearance that is none of the three keeps the live one when merged.
    assert_eq!(
        merged(json!({ "themeMode": "sepia" })).theme_mode,
        ThemeMode::Os
    );
}

#[test]
fn layout_preferences() {
    let initial = PrefsState::default();
    assert_eq!(initial.sidebar_position, SidebarPosition::Left);
    assert_eq!(initial.command_bar_position, CommandBarPosition::Top);
    let valid = json!({ "sidebarPosition": "right", "commandBarPosition": "bottom" });
    assert_eq!(migrate(valid.clone(), 16), valid);
    // A sidebar that was hidden before it held the rail is shown, once.
    assert_eq!(
        migrate(json!({ "sidebarCollapsed": true, "monoFontSize": 16 }), 17),
        json!({ "monoFontSize": 16 })
    );
    // Hidden again in the new layout, it stays hidden.
    assert_eq!(
        migrate(json!({ "sidebarCollapsed": true }), 18),
        json!({ "sidebarCollapsed": true })
    );
    // Where the file browser used to dock, and how wide it was there, is forgotten.
    for position in ["pane", "sidebar"] {
        assert_eq!(
            migrate(
                json!({ "fileBrowserPosition": position, "sftpPanelWidth": 420, "monoFontSize": 16 }),
                17
            ),
            json!({ "monoFontSize": 16 })
        );
    }
    assert_eq!(
        migrate(
            json!({ "sidebarPosition": "bottom", "commandBarPosition": "left", "monoFontSize": 16 }),
            16
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn sidebar_layout_preferences() {
    // An unpinned rail, the folder tree and cards arranged by folder.
    let initial = PrefsState::default();
    assert!(!initial.sidebar_rail_pinned);
    assert_eq!(initial.sidebar_host_view, SidebarHostView::Tree);
    assert_eq!(initial.sidebar_host_grouping, SidebarHostGrouping::Recent);
    assert_eq!(initial.hosts_tab_view, HostsTabView::Cards);
    assert_eq!(initial.hosts_tab_sort, DEFAULT_HOSTS_TABLE_SORT);
    assert_eq!(
        muxus_store::prefs::default_state_map()["hostsTabSort"],
        json!({ "descending": false })
    );
    let saved = json!({
        "sidebarRailPinned": true,
        "sidebarHostView": "scope",
        "sidebarHostGrouping": "kind",
        "hostsTabView": "table",
        "hostsTabSort": { "column": "lastUsed", "descending": true },
    });
    assert_eq!(migrate(saved.clone(), 17), saved);
    assert_eq!(
        migrate(
            json!({
                "sidebarRailPinned": "yes",
                "sidebarHostView": "grid",
                "sidebarHostGrouping": "color",
                "hostsTabView": "list",
                "hostsTabSort": { "column": "owner", "descending": false },
                "monoFontSize": 16,
            }),
            17
        ),
        json!({ "monoFontSize": 16 })
    );
    // Workloads are browsed by host until chosen otherwise.
    assert_eq!(initial.workload_grouping, WorkloadGrouping::Host);
    assert_eq!(
        migrate(json!({ "workloadGrouping": "tool" }), 17),
        json!({ "workloadGrouping": "tool" })
    );
    assert_eq!(
        migrate(json!({ "workloadGrouping": "kind" }), 17),
        json!({})
    );
}

#[test]
fn file_browser_preferences() {
    // Files and folders open on a single click by default, hidden files are listed and a
    // folder is one list of details, also for preferences saved before these existed.
    let initial = PrefsState::default();
    assert_eq!(initial.file_browser_open_gesture, FileOpenGesture::Click);
    assert!(initial.show_hidden_files);
    assert_eq!(initial.file_browser_view, FileBrowserView::Details);
    assert!(!initial.file_browser_local_side);
    let old = merged(json!({ "sftpPanelWidth": 420 }));
    assert_eq!(old.file_browser_open_gesture, FileOpenGesture::Click);
    assert!(old.show_hidden_files);
    assert_eq!(old.file_browser_view, FileBrowserView::Details);
    assert!(!old.file_browser_local_side);

    for gesture in ["click", "double-click"] {
        assert_eq!(
            migrate(json!({ "fileBrowserOpenGesture": gesture }), 18),
            json!({ "fileBrowserOpenGesture": gesture })
        );
    }
    assert_eq!(
        migrate(
            json!({ "fileBrowserOpenGesture": "hover", "monoFontSize": 16 }),
            18
        ),
        json!({ "monoFontSize": 16 })
    );
    for view in ["details", "tree", "icons", "large-icons"] {
        let kept = json!({ "fileBrowserView": view, "fileBrowserLocalSide": true });
        assert_eq!(migrate(kept.clone(), 18), kept);
    }
    assert_eq!(
        migrate(
            json!({ "fileBrowserView": "columns", "fileBrowserLocalSide": "yes", "monoFontSize": 16 }),
            18
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn option_as_meta_preference() {
    // Option types characters by default.
    assert_eq!(
        PrefsState::default().mac_option_as_meta,
        MacOptionAsMeta::Off
    );
    for value in ["off", "left", "right", "both"] {
        assert_eq!(
            migrate(json!({ "macOptionAsMeta": value }), 9),
            json!({ "macOptionAsMeta": value })
        );
    }
    assert_eq!(migrate(json!({ "macOptionAsMeta": true }), 9), json!({}));
    assert_eq!(migrate(json!({ "macOptionAsMeta": "meta" }), 9), json!({}));
}

#[test]
fn ssh_session_preferences() {
    // Open tabs reconnect by default; remembered Rex and tmux hosts stay offline.
    let defaults = PrefsState::default();
    assert!(defaults.auto_reconnect_remote);
    assert!(!defaults.rex_stay_connected);
    let old = merged(migrate(
        json!({ "rexStayConnected": true, "autoReconnectRemote": false }),
        21,
    ));
    assert!(!old.rex_stay_connected);
    assert!(!old.auto_reconnect_remote);
    assert_eq!(
        migrate(json!({ "rexStayConnected": true }), 22),
        json!({ "rexStayConnected": true })
    );
    assert_eq!(migrate(json!({ "rexStayConnected": "yes" }), 22), json!({}));
}

#[test]
fn desktop_and_device_disconnect_confirmation() {
    // The former shared preference is preserved when upgrading; afterwards the two are
    // independent choices.
    assert!(PrefsState::default().confirm_disconnect_on_close);
    assert_eq!(
        migrate(json!({ "confirmCloseConnected": false }), 18),
        json!({ "confirmCloseConnected": false, "confirmDisconnectOnClose": false })
    );
    let saved = json!({ "confirmCloseConnected": true, "confirmDisconnectOnClose": false });
    assert_eq!(migrate(saved.clone(), 18), saved);
    assert_eq!(
        migrate(json!({ "confirmDisconnectOnClose": 1 }), 19),
        json!({})
    );
    // Nothing is copied from a switch that was itself unreadable, or once v19 wrote both.
    assert_eq!(
        migrate(json!({ "confirmCloseConnected": "no" }), 18),
        json!({})
    );
    assert_eq!(
        migrate(json!({ "confirmCloseConnected": false }), 19),
        json!({ "confirmCloseConnected": false })
    );
}

#[test]
fn rex_and_tmux_preferences() {
    let initial = PrefsState::default();
    // The close button of a Rex or tmux tab asks by default, even if the existing end
    // confirmation was disabled.
    assert_eq!(initial.kept_tab_close_action, KeptTabCloseAction::Ask);
    assert_eq!(
        merged(json!({ "confirmRexEnd": false })).kept_tab_close_action,
        KeptTabCloseAction::Ask
    );
    assert_eq!(
        merged(json!({ "keptTabCloseAction": "detach" })).kept_tab_close_action,
        KeptTabCloseAction::Detach
    );
    assert_eq!(
        migrate(json!({ "keptTabCloseAction": "kill" }), 17),
        json!({})
    );
    for action in ["ask", "detach", "end"] {
        assert_eq!(
            migrate(json!({ "keptTabCloseAction": action }), 17),
            json!({ "keptTabCloseAction": action })
        );
    }

    // Asking before a Rex session or terminal is ended is on by default, also for
    // preferences saved before it existed.
    assert!(initial.confirm_rex_end);
    assert!(merged(json!({ "confirmCloseConnected": false })).confirm_rex_end);
    assert!(!merged(json!({ "confirmRexEnd": false })).confirm_rex_end);
    assert_eq!(migrate(json!({ "confirmRexEnd": "no" }), 17), json!({}));
    assert_eq!(
        migrate(json!({ "confirmRexEnd": false }), 17),
        json!({ "confirmRexEnd": false })
    );

    // Links a program in a Rex terminal asks to open are asked about first.
    assert_eq!(initial.rex_open_links, RexOpenLinks::Ask);
    assert_eq!(
        merged(json!({ "confirmRexEnd": false })).rex_open_links,
        RexOpenLinks::Ask
    );
    assert_eq!(
        merged(json!({ "rexOpenLinks": "never" })).rex_open_links,
        RexOpenLinks::Never
    );
    assert_eq!(migrate(json!({ "rexOpenLinks": "always" }), 17), json!({}));
    assert_eq!(migrate(json!({ "rexOpenLinks": true }), 17), json!({}));
    for choice in ["ask", "open", "never"] {
        assert_eq!(
            migrate(json!({ "rexOpenLinks": choice }), 17),
            json!({ "rexOpenLinks": choice })
        );
    }

    // What a new terminal is, is asked for at the + by default.
    assert_eq!(initial.new_terminals, NewTerminalKind::Ask);
    assert_eq!(
        merged(json!({ "confirmRexEnd": false })).new_terminals,
        NewTerminalKind::Ask
    );
    assert_eq!(
        merged(json!({ "newTerminals": "rex" })).new_terminals,
        NewTerminalKind::Rex
    );
    assert_eq!(
        merged(json!({ "newTerminals": "normal" })).new_terminals,
        NewTerminalKind::Normal
    );
    assert_eq!(migrate(json!({ "newTerminals": "screen" }), 17), json!({}));
    assert_eq!(migrate(json!({ "newTerminals": true }), 17), json!({}));
    for kind in ["normal", "rex", "tmux", "ask"] {
        assert_eq!(
            migrate(json!({ "newTerminals": kind }), 17),
            json!({ "newTerminals": kind })
        );
    }
}

#[test]
fn monitor_preferences() {
    let initial = PrefsState::default();
    assert_eq!(initial.monitor_columns, DEFAULT_MONITOR_COLUMNS);
    assert_eq!(initial.monitor_sort, DEFAULT_MONITOR_SORT);
    assert_eq!(initial.monitor_interval_ms, 5000.0);
    assert!(initial.monitor_kept_hosts.is_empty());
    let previous_default = json!(PREVIOUS_DEFAULT_MONITOR_COLUMNS);

    // Uptime is hidden for those who never chose columns.
    for persisted in [json!({}), json!({ "monitorColumns": previous_default })] {
        assert_eq!(
            merged(migrate(persisted, 22)).monitor_columns,
            DEFAULT_MONITOR_COLUMNS
        );
    }
    // Chosen columns stay as they are, and Uptime once it is turned on again.
    let mut with_os = PREVIOUS_DEFAULT_MONITOR_COLUMNS.to_vec();
    with_os.push("os");
    for columns in [json!(["cpu", "uptime"]), json!(with_os), json!([])] {
        assert_eq!(
            migrate(json!({ "monitorColumns": columns }), 22),
            json!({ "monitorColumns": columns })
        );
    }
    assert_eq!(
        migrate(json!({ "monitorColumns": previous_default }), 23),
        json!({ "monitorColumns": previous_default })
    );
    assert_eq!(
        merged(json!({ "monitorColumns": ["cpu", "uptime"] })).monitor_columns,
        [MonitorColumn::Cpu, MonitorColumn::Uptime]
    );

    // The rest of what the monitor keeps: read when it has its shape, dropped otherwise.
    let kept = json!({
        "monitorSort": { "key": "cpu", "descending": true },
        "monitorIntervalMs": 30000,
        "monitorKeptHosts": ["ssh:edge", "profile:abc"],
    });
    assert_eq!(migrate(kept.clone(), 22), kept);
    assert_eq!(
        migrate(
            json!({
                "monitorColumns": ["cpu", "cpu"],
                "monitorSort": { "key": "host" },
                "monitorIntervalMs": 1000,
                "monitorKeptHosts": ["ssh:edge", 7],
                "monoFontSize": 16,
            }),
            22
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn source_control_preferences() {
    let initial = PrefsState::default();
    assert!(initial.source_control_enabled);
    assert!(initial.source_control_remote);
    assert_eq!(initial.source_control_refresh_seconds, 10.0);
    assert!(initial.source_control_off_hosts.is_empty());
    let kept = json!({
        "sourceControlEnabled": false,
        "sourceControlRemote": false,
        "sourceControlRefreshSeconds": 0,
        "sourceControlOffHosts": [{ "key": "ssh:edge", "label": "edge" }],
        "srLanguageServer": false,
    });
    assert_eq!(migrate(kept.clone(), 22), kept);
    for seconds in [0, 5, 10, 30, 60] {
        assert_eq!(
            migrate(json!({ "sourceControlRefreshSeconds": seconds }), 22),
            json!({ "sourceControlRefreshSeconds": seconds })
        );
    }
    assert_eq!(
        migrate(
            json!({
                "sourceControlEnabled": "no",
                "sourceControlRemote": 0,
                "sourceControlRefreshSeconds": 15,
                "sourceControlOffHosts": [{ "key": "ssh:edge" }],
                "srLanguageServer": "off",
                "monoFontSize": 16,
            }),
            22
        ),
        json!({ "monoFontSize": 16 })
    );
    assert!(is_source_control_host_list(&json!([])));
    assert!(!is_source_control_host_list(&json!([null])));
    assert!(!is_source_control_host_list(
        &json!({ "key": "a", "label": "b" })
    ));
    let many: Vec<Value> = (0..501)
        .map(|index| json!({ "key": format!("ssh:{index}"), "label": "host" }))
        .collect();
    assert!(!is_source_control_host_list(&json!(many)));
    assert!(is_source_control_host_list(&json!(many[..500])));
    assert!(initial.sr_language_server);
}

#[test]
fn wsl_host_placement_preference() {
    assert!(PrefsState::default().wsl_host_placement.is_empty());
    assert_eq!(
        muxus_store::prefs::default_state_map()["wslHostPlacement"],
        json!({})
    );
    // Only a folder or a place under a WSL host key is kept; a map with nothing left
    // stays a map, and anything else is dropped.
    assert_eq!(
        migrate(
            json!({ "wslHostPlacement": {
                "wsl:Ubuntu": { "group": "Lab / WSL", "sortOrder": 2, "colour": "red" },
                "wsl:Debian": { "sortOrder": 1.5 },
                "wsl:Alpine": { "group": "   " },
                "wsl:Void": { "group": "x".repeat(301), "sortOrder": "3" },
                "ssh:edge": { "group": "Lab" },
                "wsl:Arch": null,
            } }),
            22
        ),
        json!({ "wslHostPlacement": {
            "wsl:Ubuntu": { "group": "Lab / WSL", "sortOrder": 2 },
            "wsl:Debian": { "sortOrder": 1.5 },
        } })
    );
    assert_eq!(
        migrate(
            json!({ "wslHostPlacement": { "ssh:edge": { "group": "Lab" } } }),
            22
        ),
        json!({ "wslHostPlacement": {} })
    );
    for wrong in [json!(["wsl:Ubuntu"]), json!("wsl:Ubuntu"), Value::Null] {
        assert_eq!(migrate(json!({ "wslHostPlacement": wrong }), 22), json!({}));
        assert!(sanitize_wsl_host_placement(&wrong).is_none());
    }
}

#[test]
fn switches_the_migration_leaves_alone() {
    // Neither is checked on the way in; a value of the wrong type reads as the default.
    let initial = PrefsState::default();
    assert_eq!(initial.middle_click_action, MiddleClickAction::Paste);
    assert!(initial.group_tabs);
    let odd = json!({ "middleClickAction": "menu", "groupTabs": "yes" });
    assert_eq!(migrate(odd.clone(), 22), odd);
    let read = merged(odd);
    assert_eq!(read.middle_click_action, MiddleClickAction::Paste);
    assert!(read.group_tabs);
    assert_eq!(
        merged(json!({ "middleClickAction": "none", "groupTabs": false })).middle_click_action,
        MiddleClickAction::None
    );
}

#[test]
fn sidebar_open_gesture_preference() {
    assert_eq!(
        PrefsState::default().sidebar_open_gesture,
        SidebarOpenGesture::Click
    );
    for gesture in ["click", "double-click"] {
        assert_eq!(
            migrate(json!({ "sidebarOpenGesture": gesture }), 16),
            json!({ "sidebarOpenGesture": gesture })
        );
    }
    assert_eq!(
        migrate(
            json!({ "sidebarOpenGesture": "triple-click", "monoFontSize": 16 }),
            16
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn status_bar_preferences() {
    let initial = PrefsState::default();
    assert!(initial.show_status_bar);
    assert_eq!(
        serde_json::to_value(&initial.status_bar_items).unwrap(),
        json!([
            "hostname", "os", "cpu", "memory", "disk", "network", "uptime", "users"
        ])
    );
    let valid = json!({ "showStatusBar": true, "statusBarItems": ["cpu", "disk"] });
    assert_eq!(migrate(valid.clone(), 17), valid);
    assert_eq!(
        migrate(json!({ "statusBarItems": [] }), 17),
        json!({ "statusBarItems": [] })
    );
    assert_eq!(
        migrate(
            json!({ "showStatusBar": "yes", "statusBarItems": ["cpu", "temperature"], "monoFontSize": 16 }),
            17
        ),
        json!({ "monoFontSize": 16 })
    );
    assert_eq!(
        migrate(json!({ "statusBarItems": ["cpu", "cpu"] }), 17),
        json!({})
    );
}

#[test]
fn terminal_file_link_activation_preference() {
    assert_eq!(
        PrefsState::default().terminal_file_link_activation,
        TerminalFileLinkActivation::Alt
    );
    for activation in ["direct", "alt", "ctrl", "meta"] {
        assert_eq!(
            migrate(json!({ "terminalFileLinkActivation": activation }), 12),
            json!({ "terminalFileLinkActivation": activation })
        );
    }
    assert_eq!(
        migrate(
            json!({ "terminalFileLinkActivation": "double-click", "monoFontSize": 16 }),
            12
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn split_pane_focus_preferences() {
    let initial = PrefsState::default();
    assert!(!initial.active_pane_border && !initial.dim_inactive_panes);
    assert_eq!(
        initial.inactive_pane_dim_strength,
        DEFAULT_INACTIVE_PANE_DIM_STRENGTH
    );
    let valid = json!({ "activePaneBorder": false, "dimInactivePanes": true, "inactivePaneDimStrength": 0.4 });
    assert_eq!(migrate(valid.clone(), 10), valid);
    assert_eq!(
        migrate(
            json!({ "activePaneBorder": "yes", "dimInactivePanes": 1, "inactivePaneDimStrength": 0.95 }),
            10
        ),
        json!({})
    );
    assert_eq!(pane_focus_opacity(true, true, 0.4), 1.0);
    assert_eq!(pane_focus_opacity(false, false, 0.4), 1.0);
    assert_eq!(pane_focus_opacity(false, true, 0.4), 0.6);
    assert_eq!(
        clamp_inactive_pane_dim_strength(f64::NAN),
        DEFAULT_INACTIVE_PANE_DIM_STRENGTH
    );
    assert_eq!(pane_focus_opacity(false, true, 1.0), 0.4);
}

#[test]
fn boolean_preferences_keep_booleans_only() {
    // New installations render on the GPU.
    assert!(PrefsState::default().webgl_renderer);
    assert_eq!(
        migrate(json!({ "webglRenderer": true }), 12),
        json!({ "webglRenderer": true })
    );
    assert_eq!(
        migrate(json!({ "webglRenderer": "off", "monoFontSize": 16 }), 12),
        json!({ "monoFontSize": 16 })
    );
    assert!(!PrefsState::default().ssh_session_summary);
    assert_eq!(
        migrate(json!({ "sshSessionSummary": true }), 16),
        json!({ "sshSessionSummary": true })
    );
    assert_eq!(
        migrate(
            json!({ "sshSessionSummary": "yes", "monoFontSize": 16 }),
            16
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn new_host_and_password_prompt_defaults() {
    let initial = PrefsState::default();
    assert!(!initial.remember_passwords_by_default);
    assert_eq!(initial.new_ssh_host_storage, NewSshHostStorage::Openssh);
    let valid = json!({ "rememberPasswordsByDefault": true, "newSshHostStorage": "muxus" });
    assert_eq!(migrate(valid.clone(), 16), valid);
    assert_eq!(
        migrate(
            json!({ "rememberPasswordsByDefault": "yes", "newSshHostStorage": "database", "monoFontSize": 16 }),
            16
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn tab_number_visibility_preference() {
    assert_eq!(
        PrefsState::default().tab_number_visibility,
        TabNumberVisibility::Shortcut
    );
    assert_eq!(
        migrate(json!({ "tabNumberVisibility": "always" }), 9),
        json!({ "tabNumberVisibility": "always" })
    );
    assert_eq!(
        migrate(json!({ "tabNumberVisibility": "sometimes" }), 9),
        json!({})
    );
    assert_eq!(
        migrate(json!({ "tabNumberVisibility": "never" }), 9),
        json!({})
    );
}

#[test]
fn terminal_color_scheme_preferences() {
    // New installations get matching light and dark schemes: nothing is pinned, and each
    // mode follows its window theme.
    let initial = PrefsState::default();
    assert_eq!(initial.light_terminal_scheme, "");
    assert_eq!(initial.dark_terminal_scheme, "");
    assert_eq!(
        initial.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
        "vscode-light"
    );
    assert_eq!(
        initial.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
        "vscode-dark"
    );
    let mut changed = PrefsState {
        light_theme: LightTheme::Linen,
        dark_theme: DarkTheme::Fjord,
        ..PrefsState::default()
    };
    assert_eq!(
        changed.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
        "paper"
    );
    assert_eq!(
        changed.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
        "nord"
    );
    changed.dark_terminal_scheme = "dracula".into();
    assert_eq!(
        changed.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
        "dracula"
    );
    // The Dracula and Nord themes bring their terminal along unless a scheme is pinned.
    for dark_theme in [DarkTheme::Dracula, DarkTheme::Nord] {
        let mut prefs = PrefsState {
            light_theme: LightTheme::Latte,
            dark_theme,
            ..PrefsState::default()
        };
        assert_eq!(
            prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
            "catppuccin-latte"
        );
        assert_eq!(
            prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
            dark_theme.id()
        );
        prefs.dark_terminal_scheme = "monokai".into();
        assert_eq!(
            prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
            "monokai"
        );
    }
    // The old default pair moves to automatic matching; pinned schemes are preserved.
    let defaults =
        json!({ "lightTerminalScheme": "vscode-light", "darkTerminalScheme": "vscode-dark" });
    assert_eq!(
        migrate(defaults.clone(), 19),
        json!({ "lightTerminalScheme": "", "darkTerminalScheme": "" })
    );
    assert_eq!(migrate(defaults.clone(), 20), defaults);
    let customized =
        json!({ "lightTerminalScheme": "vscode-light", "darkTerminalScheme": "scheme-custom" });
    assert_eq!(migrate(customized.clone(), 19), customized);

    let mut prefs = PrefsState {
        light_terminal_scheme: "paper".into(),
        dark_terminal_scheme: "dracula".into(),
        ..PrefsState::default()
    };
    assert_eq!(
        prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Light),
        "paper"
    );
    assert_eq!(
        prefs.terminal_scheme_id_for_mode(EffectiveThemeMode::Dark),
        "dracula"
    );
    assert_eq!(
        migrate(json!({ "terminalScheme": "nord" }), 8),
        json!({ "lightTerminalScheme": "nord", "darkTerminalScheme": "nord" })
    );
    assert_eq!(
        migrate(
            json!({ "terminalScheme": "nord", "lightTerminalScheme": "paper", "darkTerminalScheme": "dracula" }),
            8
        ),
        json!({ "lightTerminalScheme": "paper", "darkTerminalScheme": "dracula" })
    );

    // Custom schemes: kept when valid, a malformed list dropped.
    assert!(PrefsState::default().custom_terminal_schemes.is_empty());
    let custom = custom_scheme("scheme-custom");
    assert_eq!(
        migrate(json!({ "customTerminalSchemes": [custom] }), 16),
        json!({ "customTerminalSchemes": [custom] })
    );
    let mut broken = custom.clone();
    broken["colors"] = json!({ "background": "#000000" });
    assert_eq!(
        migrate(json!({ "customTerminalSchemes": [broken] }), 16),
        json!({})
    );

    // Deleting a custom scheme returns a theme that used it to its default.
    let other = custom_scheme("scheme-other");
    let schemes: Vec<_> = serde_json::from_value(json!([custom, other])).unwrap();
    prefs.custom_terminal_schemes = schemes;
    prefs.light_terminal_scheme = "scheme-other".into();
    prefs.dark_terminal_scheme = "scheme-custom".into();
    prefs.without_custom_terminal_scheme("scheme-custom");
    assert_eq!(prefs.custom_terminal_schemes.len(), 1);
    assert_eq!(prefs.dark_terminal_scheme, "");
    assert_eq!(prefs.light_terminal_scheme, "scheme-other");
    prefs.dark_terminal_scheme = "dracula".into();
    prefs.without_custom_terminal_scheme("scheme-other");
    assert!(prefs.custom_terminal_schemes.is_empty());
    assert_eq!(prefs.light_terminal_scheme, "");
    assert_eq!(prefs.dark_terminal_scheme, "dracula");
}

#[test]
fn terminal_font_stack_includes_the_bundled_fallbacks() {
    assert!(MONO_FONT_FALLBACK.contains("\"Pure Nerd Font\""));
    assert_eq!(
        terminal_font_stack("Iosevka"),
        format!("Iosevka, {MONO_FONT_FALLBACK}")
    );
    assert_eq!(terminal_font_stack("JetBrains Mono"), MONO_FONT_FALLBACK);
    assert_eq!(
        terminal_font_stack("\"JetBrains Mono\""),
        MONO_FONT_FALLBACK
    );
    assert_eq!(terminal_font_stack("monospace"), MONO_FONT_FALLBACK);
    assert_eq!(terminal_font_stack("  "), MONO_FONT_FALLBACK);
    assert_eq!(
        terminal_font_stack("Cascadia Code"),
        format!("\"Cascadia Code\", {MONO_FONT_FALLBACK}")
    );
}

#[test]
fn folder_preferences() {
    let persisted = json!({
        "sidebarCollapsedFolders": ["folder:prod"],
        "sidebarEmptyFolders": ["Prod/EU"],
        "sidebarFolderStyles": { "folder:prod": { "color": "#ef5350", "icon": "cloud" } },
    });
    assert_eq!(migrate(persisted.clone(), 4), persisted);
    let wrong = json!({
        "monoFontSize": 16,
        "sidebarCollapsedFolders": "folder:prod",
        "sidebarEmptyFolders": [1, 2],
        "sidebarFolderStyles": { "folder:prod": "red" },
    });
    assert_eq!(migrate(wrong.clone(), 4), json!({ "monoFontSize": 16 }));
    // The stored snapshot itself is left untouched.
    assert_eq!(wrong["sidebarCollapsedFolders"], json!("folder:prod"));
    let unknown_key = migrate(
        json!({ "sidebarFolderStyles": { "folder:prod": { "colour": "#ef5350" } } }),
        4,
    );
    assert!(unknown_key.get("sidebarFolderStyles").is_none());
    let order = json!({ "sidebarFolderOrder": { "root": ["folder:prod", "folder:lab"] } });
    assert_eq!(migrate(order.clone(), 4), order);
    assert!(
        migrate(
            json!({ "sidebarFolderOrder": { "root": "folder:prod" } }),
            4
        )
        .get("sidebarFolderOrder")
        .is_none()
    );
}

#[test]
fn sidebar_width_migration() {
    assert_eq!(
        migrate(json!({ "sidebarWidth": 248 }), 5),
        json!({ "sidebarWidth": DEFAULT_SIDEBAR_WIDTH as i64 })
    );
    assert_eq!(
        migrate(json!({ "sidebarWidth": 320 }), 5),
        json!({ "sidebarWidth": 320 })
    );
    assert_eq!(
        migrate(json!({ "sidebarWidth": 248 }), 6),
        json!({ "sidebarWidth": 248 })
    );
}

#[test]
fn retired_preferences() {
    let persisted = json!({ "termName": "xterm-kitty", "monoFontSize": 16 });
    assert_eq!(migrate(persisted.clone(), 1), json!({ "monoFontSize": 16 }));
    assert_eq!(persisted["termName"], json!("xterm-kitty"));
    assert_eq!(
        migrate(json!({ "termName": "screen-256color" }), 2),
        json!({})
    );
    assert_eq!(
        migrate(
            json!({ "terminalScheme": "muxus", "termName": "xterm-kitty" }),
            0
        ),
        json!({ "lightTerminalScheme": "vscode-dark", "darkTerminalScheme": "vscode-dark" })
    );
}

#[test]
fn local_shell_profile_preferences() {
    assert!(is_local_shell_profile_array(&json!([ubuntu_profile()])));
    assert!(!is_local_shell_profile_array(&json!([
        ubuntu_profile(),
        ubuntu_profile()
    ])));
    let mut flat_args = ubuntu_profile();
    flat_args["args"] = json!("-d Ubuntu");
    assert_eq!(
        migrate(
            json!({ "monoFontSize": 16, "localShellProfiles": [flat_args] }),
            6
        ),
        json!({ "monoFontSize": 16 })
    );
    assert!(PrefsState::default().show_wsl_distributions);
    assert_eq!(
        migrate(json!({ "showWslDistributions": false }), 16),
        json!({ "showWslDistributions": false })
    );
    assert_eq!(
        migrate(
            json!({ "showWslDistributions": "no", "monoFontSize": 16 }),
            16
        ),
        json!({ "monoFontSize": 16 })
    );
    // The file browser lists hidden files by default, also for preferences saved before the
    // setting existed; a stored value that is not a boolean is dropped.
    assert!(PrefsState::default().show_hidden_files);
    assert_eq!(
        migrate(json!({ "showHiddenFiles": "no", "monoFontSize": 16 }), 17),
        json!({ "monoFontSize": 16 })
    );
    assert_eq!(
        migrate(json!({ "showHiddenFiles": false }), 17),
        json!({ "showHiddenFiles": false })
    );
    // A default that names a profile that is gone falls back to automatic.
    assert_eq!(
        migrate(
            json!({ "localShellProfiles": [ubuntu_profile()], "defaultLocalShellProfileId": "gone" }),
            16
        ),
        json!({ "localShellProfiles": [ubuntu_profile()], "defaultLocalShellProfileId": "" })
    );
}

#[test]
fn keyword_highlighting_profile_preferences() {
    let profile = json!({
        "id": "nokia-sros",
        "name": "Nokia SR OS",
        "rules": [{
            "id": "alarm", "keyword": "MAJOR", "foreground": "#ffffff", "background": "#b91c1c",
            "caseSensitive": true, "wholeWord": true
        }],
    });
    // Also covers a built-in profile the user deleted after v15 seeded it.
    assert_eq!(
        migrate(json!({ "keywordHighlightProfiles": [profile] }), 15),
        json!({ "keywordHighlightProfiles": [profile] })
    );
    assert_eq!(
        PrefsState::default().keyword_highlight_profiles,
        builtin_highlight_profiles()
    );

    let mut seeded = builtin_highlight_profiles_json()[0].clone();
    for rule in seeded["rules"].as_array_mut().unwrap() {
        rule.as_object_mut().unwrap().shift_remove("name");
    }
    let migrated = migrate(json!({ "keywordHighlightProfiles": [seeded] }), 15);
    let profiles: Vec<muxus_core::api::KeywordHighlightProfile> =
        serde_json::from_value(migrated["keywordHighlightProfiles"].clone()).unwrap();
    assert_eq!(profiles, vec![nokia_sros_highlight_profile().clone()]);

    let mut edited = serde_json::to_value(nokia_sros_highlight_profile()).unwrap();
    edited["name"] = json!("Edge SR OS");
    edited["rules"] = json!([]);
    let migrated = migrate(json!({ "keywordHighlightProfiles": [profile, edited] }), 14);
    let ids: Vec<&str> = migrated["keywordHighlightProfiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["nokia-sros", "muxus-nokia-sros", "muxus-nokia-srlinux"]
    );
    assert_eq!(migrated["keywordHighlightProfiles"][1], edited);
    assert_eq!(
        serde_json::from_value::<muxus_core::api::KeywordHighlightProfile>(
            migrated["keywordHighlightProfiles"][2].clone()
        )
        .unwrap(),
        *nokia_srlinux_highlight_profile()
    );

    let mut bad = profile.clone();
    bad["rules"][0]["foreground"] = json!("red");
    assert_eq!(
        migrate(
            json!({ "monoFontSize": 16, "keywordHighlightProfiles": [bad] }),
            11
        ),
        json!({ "monoFontSize": 16 })
    );
}

#[test]
fn merging_keeps_live_values_that_did_not_change() {
    let current = muxus_store::prefs::default_state_map();
    let mut saved = current.clone();
    saved.insert("themeMode".into(), json!("dark"));
    saved.insert("commandButtons".into(), json!([]));
    saved.insert("set".into(), json!("not a function"));
    saved.insert("unknown".into(), json!(1));
    let merged = merge_persisted_prefs(&Value::Object(saved), &current);
    assert_eq!(merged["themeMode"], json!("dark"));
    assert_eq!(
        merged["keywordHighlightProfiles"],
        current["keywordHighlightProfiles"]
    );
    assert!(!merged.contains_key("set"));
    assert_eq!(
        merged.keys().next_back().map(String::as_str),
        Some("unknown")
    );
    // Anything but an object leaves the live state alone.
    assert_eq!(merge_persisted_prefs(&Value::Null, &current), current);
    assert_eq!(merge_persisted_prefs(&json!("text"), &current), current);
}

#[test]
fn migration_of_non_objects_returns_them_unchanged() {
    assert_eq!(migrate(Value::Null, 3), Value::Null);
    assert_eq!(migrate(json!(5), 3), json!(5));
    // An array spreads into an object of its indices, as `{ ...array }` does.
    assert_eq!(migrate(json!(["a"]), 3), json!({ "0": "a" }));
}
