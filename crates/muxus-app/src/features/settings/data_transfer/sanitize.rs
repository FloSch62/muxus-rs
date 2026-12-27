//! The second half of the restore barrier (`sanitizePreferences` in
//! `client/src/transfer-preferences.ts`): structure is validated when the file is
//! read, individual preference values here. Anything that fails is dropped
//! rather than rejecting the whole backup.

use serde_json::{Map, Value};

use muxus_core::js;
use muxus_core::paste_pacing::{
    MAX_PASTE_CHAR_DELAY_MS, MAX_PASTE_LINE_DELAY_MS, valid_paste_delay,
};
use muxus_core::protocol::MAX_SSH_KEEPALIVE_INTERVAL_SECONDS;
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::appearance::{saved_dark_theme, saved_light_theme};
use muxus_store::prefs::command_buttons::{
    default_command_group, normalize_command_button_groups, normalize_command_buttons,
};
use muxus_store::prefs::custom_schemes::is_custom_terminal_scheme_array;
use muxus_store::prefs::highlight_profiles::{is_hex_color, is_keyword_highlight_profile_array};
use muxus_store::prefs::hosts_table_sort::is_hosts_table_sort;
use muxus_store::prefs::layout::{
    MAX_INACTIVE_PANE_DIM_STRENGTH, MAX_SIDEBAR_WIDTH, MIN_ENVIRONMENTS_PANEL_WIDTH,
    MIN_INACTIVE_PANE_DIM_STRENGTH, MIN_SIDEBAR_WIDTH, is_status_bar_item_list,
};
use muxus_store::prefs::monitor::{is_monitor_column_list, is_monitor_interval, is_monitor_sort};
use muxus_store::prefs::state::{
    ENVIRONMENT_REFRESH_SECONDS, SOURCE_CONTROL_REFRESH_SECONDS, is_local_shell_profile_array,
    is_source_control_host_list, sanitize_wsl_host_placement,
};

use crate::sidebar::folder_icons::is_folder_icon_id;

use super::PREFERENCE_KEYS;

type Check = fn(&Value) -> bool;

/// The preferences whose rule is `'custom'` in `PREFERENCE_RULES`: the value needs
/// normalizing, or other settings of the same backup, so [`sanitize_preferences`] sees
/// to each of them itself.
#[cfg(test)]
const CUSTOM_RULES: &[&str] = &[
    "lightTheme",
    "darkTheme",
    "lightTerminalScheme",
    "darkTerminalScheme",
    "defaultLocalShellProfileId",
    "wslHostPlacement",
    "sourceControlOffHosts",
    "commandButtons",
    "commandButtonGroups",
    "selectedCommandButtonGroup",
    "hostsTabSort",
];

/// How a preference that is copied as it is gets checked first (`PREFERENCE_RULES`).
/// `None` for a key with a rule of its own and for anything a backup does not carry.
fn rule(key: &str) -> Option<Check> {
    let check: Check = match key {
        "themeMode" => |value| one_of(value, &["light", "os", "dark"]),
        "monoFontSize" => |value| numeric_range(value, 8.0, 24.0),
        "fontFamily" => |value| bounded_text(value, 200),
        "lineHeight" => |value| numeric_range(value, 1.0, 1.6),
        "customTerminalSchemes" => is_custom_terminal_scheme_array,
        "fontColor" | "backgroundColor" => valid_color,
        "inactivePaneDimStrength" => |value| {
            numeric_range(
                value,
                MIN_INACTIVE_PANE_DIM_STRENGTH,
                MAX_INACTIVE_PANE_DIM_STRENGTH,
            )
        },
        "scrollback" => |value| integer_range(value, 0.0, 1_000_000.0),
        "cursorStyle" => |value| one_of(value, &["block", "underline", "bar"]),
        "localShell" => |value| bounded_text(value, 4096),
        "localShellProfiles" => is_local_shell_profile_array,
        "rightClickAction" => |value| one_of(value, &["copy-paste", "paste", "menu"]),
        "middleClickAction" => |value| one_of(value, &["paste", "none"]),
        "terminalFileLinkActivation" => |value| one_of(value, &["direct", "alt", "ctrl", "meta"]),
        "pasteLineDelayMs" => |value| valid_paste_delay(value, MAX_PASTE_LINE_DELAY_MS),
        "pasteCharDelayMs" => |value| valid_paste_delay(value, MAX_PASTE_CHAR_DELAY_MS),
        "environmentRefreshSeconds" => |value| one_of_numbers(value, &ENVIRONMENT_REFRESH_SECONDS),
        "sourceControlRefreshSeconds" => {
            |value| one_of_numbers(value, &SOURCE_CONTROL_REFRESH_SECONDS)
        }
        "keptTabCloseAction" => |value| one_of(value, &["ask", "detach", "end"]),
        "newTerminals" => |value| one_of(value, &["normal", "rex", "tmux", "ask"]),
        "rexOpenLinks" => |value| one_of(value, &["ask", "open", "never"]),
        "sshKeepaliveIntervalSeconds" => {
            |value| integer_range(value, 0.0, f64::from(MAX_SSH_KEEPALIVE_INTERVAL_SECONDS))
        }
        "newSshHostStorage" => |value| one_of(value, &["openssh", "muxus"]),
        "x11Enabled" | "x11ForwardByDefault" => is_platform_switch,
        "tabNumberVisibility" => |value| one_of(value, &["shortcut", "always"]),
        "macOptionAsMeta" => |value| one_of(value, &["off", "left", "right", "both"]),
        "keybindings" => valid_keybindings,
        "commandBarPosition" => |value| one_of(value, &["top", "bottom"]),
        "statusBarItems" => is_status_bar_item_list,
        "monitorColumns" => is_monitor_column_list,
        "monitorSort" => is_monitor_sort,
        "monitorIntervalMs" => is_monitor_interval,
        "monitorKeptHosts" => |value| bounded_string_list(value, 10_000, 400),
        "keywordHighlights" => |value| {
            value.as_array().is_some_and(|rules| {
                rules.len() <= 100 && rules.iter().all(valid_keyword_highlight)
            })
        },
        "keywordHighlightProfiles" => is_keyword_highlight_profile_array,
        "sidebarPosition" => |value| one_of(value, &["left", "right"]),
        "sidebarOpenGesture" | "fileBrowserOpenGesture" => {
            |value| one_of(value, &["click", "double-click"])
        }
        "sidebarHostView" => |value| one_of(value, &["tree", "list", "scope"]),
        "sidebarHostGrouping" => |value| one_of(value, &["recent", "name", "kind"]),
        "hostsTabView" => |value| one_of(value, &["cards", "table"]),
        "sidebarWidth" => |value| numeric_range(value, MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH),
        "sidebarCollapsedFolders" | "sidebarEmptyFolders" => bounded_path_list,
        "sidebarFolderStyles" => valid_folder_styles,
        "sidebarFolderOrder" => valid_folder_order,
        "fileBrowserView" => |value| one_of(value, &["details", "tree", "icons", "large-icons"]),
        "environmentsPanelWidth" => {
            |value| numeric_range(value, MIN_ENVIRONMENTS_PANEL_WIDTH, 10_000.0)
        }
        "workloadGrouping" => |value| one_of(value, &["host", "tool"]),
        "activePaneBorder"
        | "dimInactivePanes"
        | "cursorBlink"
        | "webglRenderer"
        | "showWslDistributions"
        | "copyOnSelect"
        | "allowOsc52ClipboardWrite"
        | "pasteWarnMultiline"
        | "pasteWarnLookalikes"
        | "confirmCloseConnected"
        | "confirmDisconnectOnClose"
        | "closeTabOnCleanExit"
        | "showProgramStatus"
        | "discoverEnvironments"
        | "sourceControlEnabled"
        | "sourceControlRemote"
        | "rexStayConnected"
        | "confirmRexEnd"
        | "autoReconnectRemote"
        | "sshSessionSummary"
        | "rememberPasswordsByDefault"
        | "x11ClipboardSharing"
        | "notifyOnNewVersion"
        | "restoreScrollback"
        | "splitInheritsSession"
        | "groupTabs"
        | "showCommandBar"
        | "showStatusBar"
        | "sidebarCollapsed"
        | "sidebarRailPinned"
        | "showHiddenFiles"
        | "fileBrowserLocalSide"
        | "srLanguageServer" => Value::is_boolean,
        _ => return None,
    };
    Some(check)
}

/// The checked preferences of a backup, as a patch keyed like the stored
/// preferences (`themeMode`, `monoFontSize`, …). Keys whose value fails its
/// check are left out, so the current value stays. A legacy single
/// `terminalScheme` fills both appearances when they are missing.
pub fn sanitize_preferences(input: &Map<String, Value>) -> Map<String, Value> {
    let get = |key: &str| input.get(key);
    let mut output = Map::new();
    for key in PREFERENCE_KEYS {
        if let (Some(check), Some(value)) = (rule(key), get(key))
            && check(value)
        {
            output.insert((*key).to_owned(), value.clone());
        }
    }

    // A theme under one of its earlier names comes back under the one it has now.
    if let Some(theme) = get("lightTheme").and_then(saved_light_theme) {
        output.insert("lightTheme".to_owned(), theme.id().into());
    }
    if let Some(theme) = get("darkTheme").and_then(saved_dark_theme) {
        output.insert("darkTheme".to_owned(), theme.id().into());
    }
    let legacy_scheme = get("terminalScheme").filter(|value| valid_terminal_scheme(value));
    for key in ["lightTerminalScheme", "darkTerminalScheme"] {
        let own = get(key).filter(|value| valid_terminal_scheme(value));
        if let Some(scheme) = own.or(legacy_scheme) {
            output.insert(key.to_owned(), scheme.clone());
        }
    }
    // The default must name a profile restored together with it.
    if let Some(id) = get("defaultLocalShellProfileId").and_then(Value::as_str)
        && js::utf16_len(id) <= 200
        && (id.is_empty()
            || output
                .get("localShellProfiles")
                .and_then(Value::as_array)
                .is_some_and(|profiles| {
                    profiles
                        .iter()
                        .any(|profile| profile.get("id").and_then(Value::as_str) == Some(id))
                }))
    {
        output.insert("defaultLocalShellProfileId".to_owned(), id.into());
    }
    if let Some(placement) = get("wslHostPlacement").and_then(sanitize_wsl_host_placement) {
        output.insert("wslHostPlacement".to_owned(), Value::Object(placement));
    }
    // A backup from before closing a window had a question of its own asked one for both.
    if get("confirmDisconnectOnClose").is_none()
        && let Some(confirm) = get("confirmCloseConnected").filter(|value| value.is_boolean())
    {
        output.insert("confirmDisconnectOnClose".to_owned(), confirm.clone());
    }
    // Only what a choice is made of: its key and the name it had.
    if let Some(hosts) = get("sourceControlOffHosts")
        .filter(|value| is_source_control_host_list(value))
        .and_then(Value::as_array)
    {
        let hosts: Vec<Value> = hosts
            .iter()
            .map(|host| {
                let mut kept = Map::new();
                for key in ["key", "label"] {
                    kept.insert(key.to_owned(), host.get(key).cloned().unwrap_or_default());
                }
                Value::Object(kept)
            })
            .collect();
        output.insert("sourceControlOffHosts".to_owned(), hosts.into());
    }

    // Buttons are checked against the groups in the same backup; one from an
    // older release has none, so its buttons all land in the default group.
    let groups =
        normalize_command_button_groups(get("commandButtonGroups").unwrap_or(&Value::Null));
    if let Some(groups) = &groups
        && let Ok(value) = serde_json::to_value(groups)
    {
        output.insert("commandButtonGroups".to_owned(), value);
    }
    let fallback_groups = [default_command_group()];
    let buttons = normalize_command_buttons(
        get("commandButtons").unwrap_or(&Value::Null),
        groups.as_deref().unwrap_or(&fallback_groups),
    );
    // A shortcut that is not a bindable chord, or that the shell owns, is dropped too.
    let buttons = buttons.map(|mut buttons| {
        crate::keymap::command_buttons::keep_bindable_shortcuts(&mut buttons);
        buttons
    });
    if let Some(buttons) = buttons
        && let Ok(value) = serde_json::to_value(buttons)
    {
        output.insert("commandButtons".to_owned(), value);
    }
    if let Some(selected) = get("selectedCommandButtonGroup")
        && let Some(id) = selected.as_str()
        && groups
            .as_ref()
            .is_some_and(|groups| groups.iter().any(|group| group.id == id))
    {
        output.insert("selectedCommandButtonGroup".to_owned(), selected.clone());
    }
    if let Some(sort) = get("hostsTabSort").filter(|value| is_hosts_table_sort(value)) {
        let mut kept = Map::new();
        if let Some(column) = sort
            .get("column")
            .filter(|column| column.as_str().is_some_and(|column| !column.is_empty()))
        {
            kept.insert("column".to_owned(), column.clone());
        }
        kept.insert(
            "descending".to_owned(),
            sort.get("descending").cloned().unwrap_or_default(),
        );
        output.insert("hostsTabSort".to_owned(), Value::Object(kept));
    }
    output
}

/// Merge a [`sanitize_preferences`] patch into preferences (the store's `set(patch)`).
pub fn apply_preferences_patch(prefs: &PrefsState, patch: &Map<String, Value>) -> PrefsState {
    let mut map = prefs.to_json_map();
    for (key, value) in patch {
        map.insert(key.clone(), value.clone());
    }
    PrefsState::from_json_map(&map)
}

/// `oneOf` over names.
fn one_of(value: &Value, choices: &[&str]) -> bool {
    value.as_str().is_some_and(|text| choices.contains(&text))
}

/// `oneOf` over numbers.
fn one_of_numbers(value: &Value, choices: &[u32]) -> bool {
    value
        .as_f64()
        .is_some_and(|number| choices.iter().any(|choice| f64::from(*choice) == number))
}

/// `numericRange(min, max)`.
fn numeric_range(value: &Value, min: f64, max: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number.is_finite() && number >= min && number <= max)
}

/// `numericRange(min, max, true)`: whole numbers only.
fn integer_range(value: &Value, min: f64, max: f64) -> bool {
    super::validate::is_integer(Some(value)) && numeric_range(value, min, max)
}

fn bounded_text(value: &Value, max: usize) -> bool {
    value
        .as_str()
        .is_some_and(|text| js::utf16_len(text) <= max)
}

/// `isPlatformSwitch`: null follows the platform, which is as much a choice as on or off.
fn is_platform_switch(value: &Value) -> bool {
    value.is_null() || value.is_boolean()
}

/// `validTerminalSchemePreference`.
fn valid_terminal_scheme(value: &Value) -> bool {
    bounded_text(value, 100)
}

/// `validHexColor`: `/^#[0-9a-f]{6}$/i`.
fn valid_hex_color(value: &Value) -> bool {
    value.as_str().is_some_and(is_hex_color)
}

/// `validColor`: a hex color, or none for the scheme's own.
fn valid_color(value: &Value) -> bool {
    value.as_str() == Some("") || valid_hex_color(value)
}

/// `validKeybindings`: chords per command, bounded, and strings throughout. The keymap
/// ignores what it cannot read.
fn valid_keybindings(value: &Value) -> bool {
    value.as_object().is_some_and(|bindings| {
        bindings.len() <= 1_000
            && bindings.iter().all(|(command, chords)| {
                js::utf16_len(command) <= 200 && bounded_string_list(chords, 20, 100)
            })
    })
}

/// At most `max_items` strings of at most `max_len` UTF-16 units each.
fn bounded_string_list(value: &Value, max_items: usize, max_len: usize) -> bool {
    value.as_array().is_some_and(|entries| {
        entries.len() <= max_items && entries.iter().all(|entry| bounded_text(entry, max_len))
    })
}

/// Folder keys and paths: bounded in both count and length.
fn bounded_path_list(value: &Value) -> bool {
    bounded_string_list(value, 500, 400)
}

fn valid_folder_styles(value: &Value) -> bool {
    value.as_object().is_some_and(|styles| {
        styles.len() <= 500
            && styles.iter().all(|(key, style)| {
                js::utf16_len(key) <= 400
                    && style.as_object().is_some_and(|style| {
                        style.get("color").is_none_or(valid_hex_color)
                            && style
                                .get("icon")
                                .is_none_or(|icon| icon.as_str().is_some_and(is_folder_icon_id))
                    })
            })
    })
}

fn valid_folder_order(value: &Value) -> bool {
    value.as_object().is_some_and(|order| {
        order.len() <= 500
            && order
                .iter()
                .all(|(key, keys)| js::utf16_len(key) <= 400 && bounded_path_list(keys))
    })
}

/// A global highlighting rule (`validKeywordHighlight`).
fn valid_keyword_highlight(value: &Value) -> bool {
    let Some(rule) = value.as_object() else {
        return false;
    };
    let get = |key: &str| rule.get(key);
    let is_bool = |key: &str| get(key).is_some_and(Value::is_boolean);
    super::validate::non_empty_string(get("id"))
        && get("name").is_none_or(|name| {
            name.as_str()
                .is_some_and(|name| !name.is_empty() && js::utf16_len(name) <= 100)
        })
        && get("keyword")
            .and_then(Value::as_str)
            .is_some_and(|keyword| !keyword.is_empty() && js::utf16_len(keyword) <= 500)
        && get("foreground").is_some_and(valid_hex_color)
        && get("background").is_none_or(valid_hex_color)
        && is_bool("caseSensitive")
        && is_bool("wholeWord")
        && get("regex").is_none_or(Value::is_boolean)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key added to the list without a rule would be backed up and never restored.
    #[test]
    fn every_backed_up_preference_has_exactly_one_rule() {
        for key in PREFERENCE_KEYS {
            assert_ne!(
                rule(key).is_some(),
                CUSTOM_RULES.contains(key),
                "{key} needs either a check or a rule of its own"
            );
        }
        for key in CUSTOM_RULES {
            assert!(PREFERENCE_KEYS.contains(key), "{key} is not backed up");
        }
        for local in ["interfaceZoom", "debugMode"] {
            assert!(
                !PREFERENCE_KEYS.contains(&local),
                "{local} stays on this computer"
            );
            assert!(rule(local).is_none());
        }
    }
}
