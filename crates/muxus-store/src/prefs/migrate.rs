//! Upgrading stored preferences (`migratePrefsState`) and laying them over
//! the live ones (`mergePersistedPrefs`), ported line by line.
//!
//! Both work on JSON, as the TypeScript does: a stored snapshot is untrusted
//! until it has been migrated, and key order is kept so the written file
//! matches the Electron build's byte for byte.

use serde_json::{Map, Value};

use muxus_core::paste_pacing::{
    MAX_PASTE_CHAR_DELAY_MS, MAX_PASTE_LINE_DELAY_MS, valid_paste_delay,
};
use muxus_core::protocol::MAX_SSH_KEEPALIVE_INTERVAL_SECONDS;

use super::appearance::{saved_dark_theme, saved_light_theme};
use super::builtin_highlight_profiles::{
    is_truthy, with_builtin_highlight_profiles_json, with_builtin_rule_names_json,
};
use super::command_buttons::{
    default_command_group, normalize_command_button_groups, normalize_command_buttons,
};
use super::custom_schemes::is_custom_terminal_scheme_array;
use super::highlight_profiles::is_keyword_highlight_profile_array;
use super::hosts_table_sort::is_hosts_table_sort;
use super::layout::{
    DEFAULT_SIDEBAR_WIDTH, MAX_INACTIVE_PANE_DIM_STRENGTH, MIN_ENVIRONMENTS_PANEL_WIDTH,
    MIN_INACTIVE_PANE_DIM_STRENGTH, PREVIOUS_DEFAULT_SIDEBAR_WIDTH, is_status_bar_item_list,
};
use super::monitor::{
    PREVIOUS_DEFAULT_MONITOR_COLUMNS, is_monitor_column_list, is_monitor_interval, is_monitor_sort,
};
use super::state::{
    ENVIRONMENT_REFRESH_SECONDS, SOURCE_CONTROL_REFRESH_SECONDS, is_local_shell_profile_array,
    is_source_control_host_list, sanitize_wsl_host_placement,
};

fn is_one_of(value: Option<&Value>, allowed: &[&str]) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| allowed.contains(&text))
}

fn is_bool(value: Option<&Value>) -> bool {
    value.is_some_and(Value::is_boolean)
}

/// `isThemeMode`.
fn is_theme_mode(value: Option<&Value>) -> bool {
    is_one_of(value, &["light", "os", "dark"])
}

/// A number that is one of the offered ones.
fn is_listed_number(value: Option<&Value>, offered: &[u32]) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|number| offered.iter().any(|&entry| f64::from(entry) == number))
}

fn is_string_array(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|entries| entries.iter().all(Value::is_string))
}

fn is_folder_order_map(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|map| map.values().all(is_string_array))
}

fn is_folder_style_map(value: &Value) -> bool {
    value.as_object().is_some_and(|map| {
        map.values().all(|style| {
            style.as_object().is_some_and(|style| {
                style
                    .iter()
                    .all(|(key, entry)| (key == "color" || key == "icon") && entry.is_string())
            })
        })
    })
}

/// `delete state[key]` when `keep` says the value is unusable.
fn drop_unless(state: &mut Map<String, Value>, key: &str, keep: impl Fn(Option<&Value>) -> bool) {
    if !keep(state.get(key)) {
        state.shift_remove(key);
    }
}

/// `{ ...persisted }`: an object's own keys, an array's indices as keys.
fn spread(persisted: &Value) -> Option<Map<String, Value>> {
    match persisted {
        Value::Object(map) => Some(map.clone()),
        Value::Array(entries) => Some(
            entries
                .iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value.clone()))
                .collect(),
        ),
        _ => None,
    }
}

/// Upgrade persisted preferences without mutating the storage snapshot.
/// `version` is the stored envelope's version.
pub fn migrate_prefs_state(persisted: &Value, version: f64) -> Value {
    let Some(mut state) = spread(persisted) else {
        return persisted.clone();
    };
    let state = &mut state;
    // A missing or invalid value falls through to the store's System default.
    drop_unless(state, "themeMode", is_theme_mode);
    match state.get("lightTheme").and_then(saved_light_theme) {
        Some(theme) => {
            state.insert("lightTheme".into(), Value::from(theme.id()));
        }
        None => {
            state.shift_remove("lightTheme");
        }
    }
    match state.get("darkTheme").and_then(saved_dark_theme) {
        Some(theme) => {
            state.insert("darkTheme".into(), Value::from(theme.id()));
        }
        None => {
            state.shift_remove("darkTheme");
        }
    }
    // v20 saved Cloud alongside both Graphite and the original Dark by default.
    // Move that pair once so a later explicit choice of Cloud still sticks.
    if version == 20.0
        && state.get("lightTheme").and_then(Value::as_str) == Some("cloud")
        && state.get("darkTheme").and_then(Value::as_str) == Some("dark")
    {
        state.insert("lightTheme".into(), Value::from("light"));
    }
    drop_unless(state, "tabNumberVisibility", |v| {
        is_one_of(v, &["shortcut", "always"])
    });
    drop_unless(state, "macOptionAsMeta", |v| {
        is_one_of(v, &["off", "left", "right", "both"])
    });
    drop_unless(state, "sidebarPosition", |v| {
        is_one_of(v, &["left", "right"])
    });
    drop_unless(state, "commandBarPosition", |v| {
        is_one_of(v, &["top", "bottom"])
    });
    // The file browser once had a place beside its terminal and a width for it.
    state.shift_remove("fileBrowserPosition");
    state.shift_remove("sftpPanelWidth");
    // Hiding the sidebar used to hide the hosts and nothing else. It now holds
    // settings, files, tunnels and the rest of what the top bar had, so a window
    // that hid it before meets it shown once and can hide it again.
    if version < 18.0 {
        state.shift_remove("sidebarCollapsed");
    }
    drop_unless(state, "sidebarOpenGesture", |v| {
        is_one_of(v, &["click", "double-click"])
    });
    drop_unless(state, "sidebarRailPinned", is_bool);
    drop_unless(state, "sidebarHostView", |v| {
        is_one_of(v, &["tree", "list", "scope"])
    });
    drop_unless(state, "sidebarHostGrouping", |v| {
        is_one_of(v, &["recent", "name", "kind"])
    });
    drop_unless(state, "workloadGrouping", |v| {
        is_one_of(v, &["host", "tool"])
    });
    drop_unless(state, "hostsTabView", |v| is_one_of(v, &["cards", "table"]));
    drop_unless(state, "hostsTabSort", |v| {
        v.is_some_and(is_hosts_table_sort)
    });
    drop_unless(state, "terminalFileLinkActivation", |v| {
        is_one_of(v, &["direct", "alt", "ctrl", "meta"])
    });
    drop_unless(state, "sshKeepaliveIntervalSeconds", |v| {
        v.and_then(Value::as_f64).is_some_and(|seconds| {
            seconds.fract() == 0.0
                && seconds >= 0.0
                && seconds <= f64::from(MAX_SSH_KEEPALIVE_INTERVAL_SECONDS)
        })
    });
    drop_unless(state, "sshSessionSummary", is_bool);
    drop_unless(state, "confirmCloseConnected", is_bool);
    // One switch asked before every close until v19; the new one starts as it was.
    if version < 19.0
        && !state.contains_key("confirmDisconnectOnClose")
        && let Some(confirm) = state.get("confirmCloseConnected").cloned()
    {
        state.insert("confirmDisconnectOnClose".into(), confirm);
    }
    drop_unless(state, "confirmDisconnectOnClose", is_bool);
    drop_unless(state, "closeTabOnCleanExit", is_bool);
    drop_unless(state, "showProgramStatus", is_bool);
    drop_unless(state, "discoverEnvironments", is_bool);
    drop_unless(state, "sourceControlEnabled", is_bool);
    drop_unless(state, "sourceControlRemote", is_bool);
    drop_unless(state, "sourceControlRefreshSeconds", |v| {
        is_listed_number(v, &SOURCE_CONTROL_REFRESH_SECONDS)
    });
    drop_unless(state, "sourceControlOffHosts", |v| {
        v.is_some_and(is_source_control_host_list)
    });
    // Earlier versions wrote true by default, even when nobody chose background SSH.
    if version < 22.0 {
        state.shift_remove("rexStayConnected");
    }
    drop_unless(state, "rexStayConnected", is_bool);
    drop_unless(state, "confirmRexEnd", is_bool);
    drop_unless(state, "keptTabCloseAction", |v| {
        is_one_of(v, &["ask", "detach", "end"])
    });
    drop_unless(state, "newTerminals", |v| {
        is_one_of(v, &["normal", "rex", "tmux", "ask"])
    });
    drop_unless(state, "rexOpenLinks", |v| {
        is_one_of(v, &["ask", "open", "never"])
    });
    drop_unless(state, "environmentsPanelWidth", |v| {
        v.and_then(Value::as_f64)
            .is_some_and(|width| width.is_finite() && width >= MIN_ENVIRONMENTS_PANEL_WIDTH)
    });
    drop_unless(state, "environmentRefreshSeconds", |v| {
        is_listed_number(v, &ENVIRONMENT_REFRESH_SECONDS)
    });
    drop_unless(state, "pasteLineDelayMs", |v| {
        v.is_some_and(|v| valid_paste_delay(v, MAX_PASTE_LINE_DELAY_MS))
    });
    drop_unless(state, "pasteCharDelayMs", |v| {
        v.is_some_and(|v| valid_paste_delay(v, MAX_PASTE_CHAR_DELAY_MS))
    });
    drop_unless(state, "showStatusBar", is_bool);
    drop_unless(state, "statusBarItems", |v| {
        v.is_some_and(is_status_bar_item_list)
    });
    drop_unless(state, "monitorColumns", |v| {
        v.is_some_and(is_monitor_column_list)
    });
    // Every saved setting took a copy of the default columns along, Uptime among
    // them until v23. That copy was never a choice, so it follows the default.
    if version < 23.0
        && state.get("monitorColumns").is_some_and(|columns| {
            same_json(
                columns,
                &serde_json::json!(PREVIOUS_DEFAULT_MONITOR_COLUMNS),
            )
        })
    {
        state.shift_remove("monitorColumns");
    }
    drop_unless(state, "monitorSort", |v| v.is_some_and(is_monitor_sort));
    drop_unless(state, "monitorIntervalMs", |v| {
        v.is_some_and(is_monitor_interval)
    });
    drop_unless(state, "monitorKeptHosts", |v| {
        v.is_some_and(is_string_array)
    });
    drop_unless(state, "rememberPasswordsByDefault", is_bool);
    drop_unless(state, "newSshHostStorage", |v| {
        is_one_of(v, &["openssh", "muxus"])
    });
    drop_unless(state, "activePaneBorder", is_bool);
    drop_unless(state, "dimInactivePanes", is_bool);
    drop_unless(state, "webglRenderer", is_bool);
    drop_unless(state, "showWslDistributions", is_bool);
    match state
        .get("wslHostPlacement")
        .and_then(sanitize_wsl_host_placement)
    {
        Some(placement) => {
            state.insert("wslHostPlacement".into(), Value::Object(placement));
        }
        None => {
            state.shift_remove("wslHostPlacement");
        }
    }
    drop_unless(state, "showHiddenFiles", is_bool);
    drop_unless(state, "fileBrowserView", |v| {
        is_one_of(v, &["details", "tree", "icons", "large-icons"])
    });
    drop_unless(state, "fileBrowserOpenGesture", |v| {
        is_one_of(v, &["click", "double-click"])
    });
    drop_unless(state, "fileBrowserLocalSide", is_bool);
    drop_unless(state, "srLanguageServer", is_bool);
    drop_unless(state, "inactivePaneDimStrength", |v| {
        v.and_then(Value::as_f64).is_some_and(|strength| {
            strength.is_finite()
                && (MIN_INACTIVE_PANE_DIM_STRENGTH..=MAX_INACTIVE_PANE_DIM_STRENGTH)
                    .contains(&strength)
        })
    });
    // v0 shipped the Muxus scheme as the default; stored copies of that
    // default follow the new one.
    let mut legacy_terminal_scheme = state.get("terminalScheme").cloned();
    if version == 0.0 && legacy_terminal_scheme.as_ref().and_then(Value::as_str) == Some("muxus") {
        legacy_terminal_scheme = Some(Value::String("vscode-dark".into()));
    }
    // v9 split the single scheme preference by effective appearance. Copying
    // the old value to both modes preserves the terminal users saw before the
    // upgrade; they can then choose a different scheme for either mode.
    if version < 9.0
        && let Some(legacy) = legacy_terminal_scheme.filter(Value::is_string)
    {
        if !state
            .get("lightTerminalScheme")
            .is_some_and(Value::is_string)
        {
            state.insert("lightTerminalScheme".into(), legacy.clone());
        }
        if !state
            .get("darkTerminalScheme")
            .is_some_and(Value::is_string)
        {
            state.insert("darkTerminalScheme".into(), legacy);
        }
    }
    state.shift_remove("terminalScheme");
    // v20 pairs app themes with terminal schemes. The old default pair still
    // looks the same, and follows the app if the user picks a different theme.
    if version < 20.0
        && state.get("lightTerminalScheme").and_then(Value::as_str) == Some("vscode-light")
        && state.get("darkTerminalScheme").and_then(Value::as_str) == Some("vscode-dark")
    {
        state.insert("lightTerminalScheme".into(), Value::from(""));
        state.insert("darkTerminalScheme".into(), Value::from(""));
    }
    drop_unless(state, "customTerminalSchemes", |v| {
        v.is_some_and(is_custom_terminal_scheme_array)
    });
    // TERM is fixed by the backend now; remove the retired client override.
    state.shift_remove("termName");
    // Folder presentation arrived in v5. A restored or hand-edited snapshot can
    // carry the wrong shape here, and every reader assumes the right one.
    drop_unless(state, "sidebarCollapsedFolders", |v| {
        v.is_some_and(is_string_array)
    });
    drop_unless(state, "sidebarEmptyFolders", |v| {
        v.is_some_and(is_string_array)
    });
    drop_unless(state, "sidebarFolderStyles", |v| {
        v.is_some_and(is_folder_style_map)
    });
    drop_unless(state, "sidebarFolderOrder", |v| {
        v.is_some_and(is_folder_order_map)
    });
    let local_shell_profiles = state
        .get("localShellProfiles")
        .filter(|v| is_local_shell_profile_array(v))
        .cloned();
    if local_shell_profiles.is_none() {
        state.shift_remove("localShellProfiles");
    }
    match state
        .get("defaultLocalShellProfileId")
        .and_then(Value::as_str)
    {
        None => {
            state.shift_remove("defaultLocalShellProfileId");
        }
        Some(id) if !id.is_empty() => {
            let known = local_shell_profiles
                .as_ref()
                .and_then(Value::as_array)
                .is_some_and(|profiles| {
                    profiles
                        .iter()
                        .any(|profile| profile.get("id").and_then(Value::as_str) == Some(id))
                });
            if !known {
                state.insert(
                    "defaultLocalShellProfileId".into(),
                    Value::String(String::new()),
                );
            }
        }
        Some(_) => {}
    }
    drop_unless(state, "keywordHighlightProfiles", |v| {
        v.is_some_and(is_keyword_highlight_profile_array)
    });
    // Groups and colors arrived in v17. Earlier buttons carry neither and stay
    // in the default group; a malformed entry is dropped rather than all of them.
    let groups =
        normalize_command_button_groups(state.get("commandButtonGroups").unwrap_or(&Value::Null));
    match &groups {
        Some(groups) => {
            state.insert(
                "commandButtonGroups".into(),
                serde_json::to_value(groups).unwrap_or(Value::Null),
            );
        }
        None => {
            state.shift_remove("commandButtonGroups");
        }
    }
    let effective_groups = groups
        .clone()
        .unwrap_or_else(|| vec![default_command_group()]);
    match normalize_command_buttons(
        state.get("commandButtons").unwrap_or(&Value::Null),
        &effective_groups,
    ) {
        Some(buttons) => {
            state.insert(
                "commandButtons".into(),
                serde_json::to_value(buttons).unwrap_or(Value::Null),
            );
        }
        None => {
            state.shift_remove("commandButtons");
        }
    }
    drop_unless(state, "selectedCommandButtonGroup", |v| {
        v.and_then(Value::as_str)
            .is_some_and(|id| effective_groups.iter().any(|group| group.id == id))
    });
    // Built-in platform profiles arrived in v15. Existing installations get
    // them once; one deleted afterwards stays deleted. A snapshot without the
    // key picks them up from the store defaults instead.
    if version < 15.0
        && let Some(profiles) = state
            .get("keywordHighlightProfiles")
            .filter(|v| is_truthy(v))
            .and_then(Value::as_array)
    {
        let next = with_builtin_highlight_profiles_json(profiles);
        state.insert("keywordHighlightProfiles".into(), Value::Array(next));
    }
    // v16 named the built-in rules; copies seeded by v15 get the names as well.
    if version < 16.0
        && let Some(profiles) = state
            .get("keywordHighlightProfiles")
            .filter(|v| is_truthy(v))
            .and_then(Value::as_array)
    {
        let next = with_builtin_rule_names_json(profiles);
        state.insert("keywordHighlightProfiles".into(), Value::Array(next));
    }
    // The sidebar grew in v6 to fit its search box. A stored copy of the old
    // default was never a choice, so it follows; a dragged width is left alone.
    if version < 6.0
        && state.get("sidebarWidth").and_then(Value::as_f64) == Some(PREVIOUS_DEFAULT_SIDEBAR_WIDTH)
    {
        state.insert(
            "sidebarWidth".into(),
            muxus_core::js::js_number(DEFAULT_SIDEBAR_WIDTH),
        );
    }
    Value::Object(std::mem::take(state))
}

/// `JSON.stringify(a) === JSON.stringify(b)`: equal values written in the
/// same key order.
pub fn same_json(left: &Value, right: &Value) -> bool {
    // Compared as written text: map equality alone would ignore key order.
    serde_json::to_string(left).ok() == serde_json::to_string(right).ok()
}

/// Lay persisted preferences over the live ones. Values that did not change
/// keep their live copy (`mergePersistedPrefs`); new keys are appended in the
/// persisted order. A persisted value that is not an object leaves the live
/// state as it is.
pub fn merge_persisted_prefs(
    persisted: &Value,
    current: &Map<String, Value>,
) -> Map<String, Value> {
    let Some(persisted) = spread(persisted) else {
        return current.clone();
    };
    let mut next = current.clone();
    for (key, value) in &persisted {
        // The store's setter is a function in the live state; never replaced.
        if key == "set" {
            continue;
        }
        if key == "themeMode" && !is_theme_mode(Some(value)) {
            continue;
        }
        // A theme of the other mode, or one this build does not have, keeps the live one.
        if key == "lightTheme" || key == "darkTheme" {
            let id = if key == "lightTheme" {
                saved_light_theme(value).map(|theme| theme.id())
            } else {
                saved_dark_theme(value).map(|theme| theme.id())
            };
            if let Some(id) = id {
                next.insert(key.clone(), Value::from(id));
            }
            continue;
        }
        let keep_live = current.get(key).is_some_and(|live| same_json(live, value));
        if !keep_live {
            next.insert(key.clone(), value.clone());
        }
    }
    next
}
