//! The second half of the restore barrier (`sanitizePreferences` in
//! `client/src/data-transfer.ts`): structure is validated when the file is
//! read, individual preference values here. Anything that fails is dropped
//! rather than rejecting the whole backup.

use serde_json::{Map, Value};

use muxus_core::js;
use muxus_core::paste_pacing::{
    MAX_PASTE_CHAR_DELAY_MS, MAX_PASTE_LINE_DELAY_MS, valid_paste_delay,
};
use muxus_core::protocol::MAX_SSH_KEEPALIVE_INTERVAL_SECONDS;
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::command_buttons::{
    default_command_group, normalize_command_button_groups, normalize_command_buttons,
};
use muxus_store::prefs::custom_schemes::is_custom_terminal_scheme_array;
use muxus_store::prefs::highlight_profiles::{is_hex_color, is_keyword_highlight_profile_array};
use muxus_store::prefs::layout::{
    MAX_INACTIVE_PANE_DIM_STRENGTH, MAX_SIDEBAR_WIDTH, MIN_ENVIRONMENTS_PANEL_WIDTH,
    MIN_INACTIVE_PANE_DIM_STRENGTH, MIN_SIDEBAR_WIDTH, is_status_bar_item_list,
};
use muxus_store::prefs::migrate::{
    is_hosts_table_sort, is_monitor_column_list, is_monitor_interval, is_monitor_sort,
};
use muxus_store::prefs::state::{ENVIRONMENT_REFRESH_SECONDS, is_local_shell_profile_array};

use crate::sidebar::folder_icons::is_folder_icon_id;

/// The checked preferences of a backup, as a patch keyed like the stored
/// preferences (`themeMode`, `monoFontSize`, …). Keys whose value fails its
/// check are left out, so the current value stays. A legacy single
/// `terminalScheme` fills both appearances when they are missing.
pub fn sanitize_preferences(input: &Map<String, Value>) -> Map<String, Value> {
    let get = |key: &str| input.get(key);
    let mut output = Map::new();
    let keep = |output: &mut Map<String, Value>, key: &str, ok: bool| {
        if ok && let Some(value) = input.get(key) {
            output.insert(key.to_string(), value.clone());
        }
    };

    keep(
        &mut output,
        "themeMode",
        one_of(get("themeMode"), &["light", "dark", "os"]),
    );
    keep(
        &mut output,
        "monoFontSize",
        finite_range(get("monoFontSize"), 8.0, 24.0),
    );
    keep(
        &mut output,
        "fontFamily",
        bounded_text(get("fontFamily"), 200),
    );
    keep(
        &mut output,
        "lineHeight",
        finite_range(get("lineHeight"), 1.0, 1.6),
    );
    let legacy_scheme = get("terminalScheme").filter(|value| valid_terminal_scheme(value));
    for key in ["lightTerminalScheme", "darkTerminalScheme"] {
        if get(key).is_some_and(valid_terminal_scheme) {
            keep(&mut output, key, true);
        } else if let Some(legacy) = legacy_scheme {
            output.insert(key.to_string(), legacy.clone());
        }
    }
    keep(
        &mut output,
        "customTerminalSchemes",
        get("customTerminalSchemes").is_some_and(is_custom_terminal_scheme_array),
    );
    for key in ["fontColor", "backgroundColor"] {
        let ok = get(key).is_some_and(|value| value.as_str() == Some("") || valid_hex_color(value));
        keep(&mut output, key, ok);
    }
    keep(
        &mut output,
        "activePaneBorder",
        is_bool(get("activePaneBorder")),
    );
    keep(
        &mut output,
        "dimInactivePanes",
        is_bool(get("dimInactivePanes")),
    );
    keep(
        &mut output,
        "inactivePaneDimStrength",
        finite_range(
            get("inactivePaneDimStrength"),
            MIN_INACTIVE_PANE_DIM_STRENGTH,
            MAX_INACTIVE_PANE_DIM_STRENGTH,
        ),
    );
    keep(
        &mut output,
        "scrollback",
        is_integer(get("scrollback")) && finite_range(get("scrollback"), 0.0, 1_000_000.0),
    );
    keep(&mut output, "cursorBlink", is_bool(get("cursorBlink")));
    keep(
        &mut output,
        "cursorStyle",
        one_of(get("cursorStyle"), &["block", "underline", "bar"]),
    );
    keep(&mut output, "webglRenderer", is_bool(get("webglRenderer")));
    keep(
        &mut output,
        "localShell",
        bounded_text(get("localShell"), 4096),
    );
    keep(
        &mut output,
        "localShellProfiles",
        get("localShellProfiles").is_some_and(is_local_shell_profile_array),
    );
    // The default must name a profile restored together with it.
    let default_profile_ok = get("defaultLocalShellProfileId")
        .and_then(Value::as_str)
        .is_some_and(|id| {
            js::utf16_len(id) <= 200
                && (id.is_empty()
                    || output
                        .get("localShellProfiles")
                        .and_then(Value::as_array)
                        .is_some_and(|profiles| {
                            profiles.iter().any(|profile| {
                                profile.get("id").and_then(Value::as_str) == Some(id)
                            })
                        }))
        });
    keep(
        &mut output,
        "defaultLocalShellProfileId",
        default_profile_ok,
    );
    for key in [
        "showWslDistributions",
        "copyOnSelect",
        "allowOsc52ClipboardWrite",
    ] {
        keep(&mut output, key, is_bool(get(key)));
    }
    keep(
        &mut output,
        "rightClickAction",
        one_of(get("rightClickAction"), &["copy-paste", "paste", "menu"]),
    );
    keep(
        &mut output,
        "terminalFileLinkActivation",
        one_of(
            get("terminalFileLinkActivation"),
            &["direct", "alt", "ctrl", "meta"],
        ),
    );
    keep(
        &mut output,
        "pasteWarnMultiline",
        is_bool(get("pasteWarnMultiline")),
    );
    keep(
        &mut output,
        "pasteWarnLookalikes",
        is_bool(get("pasteWarnLookalikes")),
    );
    keep(
        &mut output,
        "pasteLineDelayMs",
        get("pasteLineDelayMs")
            .is_some_and(|value| valid_paste_delay(value, MAX_PASTE_LINE_DELAY_MS)),
    );
    keep(
        &mut output,
        "pasteCharDelayMs",
        get("pasteCharDelayMs")
            .is_some_and(|value| valid_paste_delay(value, MAX_PASTE_CHAR_DELAY_MS)),
    );
    for key in [
        "confirmCloseConnected",
        "closeTabOnCleanExit",
        "showProgramStatus",
        "discoverEnvironments",
    ] {
        keep(&mut output, key, is_bool(get(key)));
    }
    keep(
        &mut output,
        "environmentRefreshSeconds",
        get("environmentRefreshSeconds")
            .and_then(Value::as_f64)
            .is_some_and(|seconds| {
                ENVIRONMENT_REFRESH_SECONDS
                    .iter()
                    .any(|&allowed| f64::from(allowed) == seconds)
            }),
    );
    keep(
        &mut output,
        "autoReconnectRemote",
        is_bool(get("autoReconnectRemote")),
    );
    keep(
        &mut output,
        "sshKeepaliveIntervalSeconds",
        is_integer(get("sshKeepaliveIntervalSeconds"))
            && finite_range(
                get("sshKeepaliveIntervalSeconds"),
                0.0,
                f64::from(MAX_SSH_KEEPALIVE_INTERVAL_SECONDS),
            ),
    );
    for key in ["sshSessionSummary", "rememberPasswordsByDefault"] {
        keep(&mut output, key, is_bool(get(key)));
    }
    keep(
        &mut output,
        "newSshHostStorage",
        one_of(get("newSshHostStorage"), &["openssh", "muxus"]),
    );
    // Null follows the platform, which is as much a choice as on or off.
    for key in ["x11Enabled", "x11ForwardByDefault"] {
        keep(
            &mut output,
            key,
            get(key).is_some_and(|value| value.is_null() || value.is_boolean()),
        );
    }
    for key in [
        "x11ClipboardSharing",
        "notifyOnNewVersion",
        "restoreScrollback",
        "splitInheritsSession",
    ] {
        keep(&mut output, key, is_bool(get(key)));
    }
    keep(
        &mut output,
        "tabNumberVisibility",
        one_of(get("tabNumberVisibility"), &["shortcut", "always"]),
    );
    keep(
        &mut output,
        "macOptionAsMeta",
        one_of(get("macOptionAsMeta"), &["off", "left", "right", "both"]),
    );
    keep(
        &mut output,
        "keybindings",
        valid_keybindings(get("keybindings")),
    );

    // Buttons are checked against the groups in the same backup; one from an
    // older release has none, so its buttons all land in the default group.
    let groups =
        normalize_command_button_groups(get("commandButtonGroups").unwrap_or(&Value::Null));
    if let Some(groups) = &groups
        && let Ok(value) = serde_json::to_value(groups)
    {
        output.insert("commandButtonGroups".to_string(), value);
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
        output.insert("commandButtons".to_string(), value);
    }
    let selected_ok = get("selectedCommandButtonGroup")
        .and_then(Value::as_str)
        .is_some_and(|selected| {
            groups
                .as_ref()
                .is_some_and(|groups| groups.iter().any(|group| group.id == selected))
        });
    keep(&mut output, "selectedCommandButtonGroup", selected_ok);
    keep(
        &mut output,
        "showCommandBar",
        is_bool(get("showCommandBar")),
    );
    keep(
        &mut output,
        "commandBarPosition",
        one_of(get("commandBarPosition"), &["top", "bottom"]),
    );
    keep(&mut output, "showStatusBar", is_bool(get("showStatusBar")));
    keep(
        &mut output,
        "statusBarItems",
        get("statusBarItems").is_some_and(is_status_bar_item_list),
    );
    keep(
        &mut output,
        "monitorColumns",
        get("monitorColumns").is_some_and(is_monitor_column_list),
    );
    keep(
        &mut output,
        "monitorSort",
        get("monitorSort").is_some_and(is_monitor_sort),
    );
    keep(
        &mut output,
        "monitorIntervalMs",
        get("monitorIntervalMs").is_some_and(is_monitor_interval),
    );
    keep(
        &mut output,
        "monitorKeptHosts",
        get("monitorKeptHosts")
            .and_then(Value::as_array)
            .is_some_and(|keys| {
                keys.len() <= 10_000
                    && keys
                        .iter()
                        .all(|key| key.as_str().is_some_and(|key| js::utf16_len(key) <= 400))
            }),
    );
    keep(
        &mut output,
        "keywordHighlights",
        get("keywordHighlights")
            .and_then(Value::as_array)
            .is_some_and(|rules| rules.len() <= 100 && rules.iter().all(valid_keyword_highlight)),
    );
    keep(
        &mut output,
        "keywordHighlightProfiles",
        get("keywordHighlightProfiles").is_some_and(is_keyword_highlight_profile_array),
    );
    keep(
        &mut output,
        "sidebarCollapsed",
        is_bool(get("sidebarCollapsed")),
    );
    keep(
        &mut output,
        "sidebarPosition",
        one_of(get("sidebarPosition"), &["left", "right"]),
    );
    keep(
        &mut output,
        "sidebarOpenGesture",
        one_of(get("sidebarOpenGesture"), &["click", "double-click"]),
    );
    keep(
        &mut output,
        "sidebarRailPinned",
        is_bool(get("sidebarRailPinned")),
    );
    keep(
        &mut output,
        "sidebarHostView",
        one_of(get("sidebarHostView"), &["tree", "list", "scope"]),
    );
    keep(
        &mut output,
        "sidebarHostGrouping",
        one_of(get("sidebarHostGrouping"), &["recent", "name", "kind"]),
    );
    keep(
        &mut output,
        "hostsTabView",
        one_of(get("hostsTabView"), &["cards", "table"]),
    );
    if let Some(sort) = get("hostsTabSort").filter(|sort| is_hosts_table_sort(sort)) {
        // Only the two fields the sort has.
        let mut clean = Map::new();
        if let Some(column) = sort.get("column") {
            clean.insert("column".to_string(), column.clone());
        }
        clean.insert("descending".to_string(), sort["descending"].clone());
        output.insert("hostsTabSort".to_string(), Value::Object(clean));
    }
    keep(
        &mut output,
        "sidebarWidth",
        finite_range(get("sidebarWidth"), MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH),
    );
    keep(
        &mut output,
        "showHiddenFiles",
        is_bool(get("showHiddenFiles")),
    );
    // The panel fits itself to the window it is shown in, so only nonsense is refused.
    keep(
        &mut output,
        "environmentsPanelWidth",
        finite_range(
            get("environmentsPanelWidth"),
            MIN_ENVIRONMENTS_PANEL_WIDTH,
            10_000.0,
        ),
    );
    keep(
        &mut output,
        "sidebarCollapsedFolders",
        bounded_path_list(get("sidebarCollapsedFolders")),
    );
    keep(
        &mut output,
        "sidebarEmptyFolders",
        bounded_path_list(get("sidebarEmptyFolders")),
    );
    keep(
        &mut output,
        "sidebarFolderStyles",
        valid_folder_styles(get("sidebarFolderStyles")),
    );
    keep(
        &mut output,
        "sidebarFolderOrder",
        valid_folder_order(get("sidebarFolderOrder")),
    );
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

/// Chords per command: bounded, and strings throughout. The keymap ignores what it cannot read.
fn valid_keybindings(value: Option<&Value>) -> bool {
    value.and_then(Value::as_object).is_some_and(|bindings| {
        bindings.len() <= 1_000
            && bindings.iter().all(|(command, chords)| {
                js::utf16_len(command) <= 200
                    && chords.as_array().is_some_and(|chords| {
                        chords.len() <= 20
                            && chords.iter().all(|chord| {
                                chord
                                    .as_str()
                                    .is_some_and(|chord| js::utf16_len(chord) <= 100)
                            })
                    })
            })
    })
}

fn is_bool(value: Option<&Value>) -> bool {
    value.is_some_and(Value::is_boolean)
}

fn is_integer(value: Option<&Value>) -> bool {
    super::validate::is_integer(value)
}

fn one_of(value: Option<&Value>, choices: &[&str]) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| choices.contains(&text))
}

fn bounded_text(value: Option<&Value>, max: usize) -> bool {
    value
        .and_then(Value::as_str)
        .is_some_and(|text| js::utf16_len(text) <= max)
}

/// `validTerminalSchemePreference`.
fn valid_terminal_scheme(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| js::utf16_len(text) <= 100)
}

/// `finiteRange`.
fn finite_range(value: Option<&Value>, min: f64, max: f64) -> bool {
    value
        .and_then(Value::as_f64)
        .is_some_and(|number| number.is_finite() && number >= min && number <= max)
}

/// `validHexColor`: `/^#[0-9a-f]{6}$/i`.
fn valid_hex_color(value: &Value) -> bool {
    value.as_str().is_some_and(is_hex_color)
}

/// Folder keys and paths: bounded in both count and length.
fn bounded_path_list(value: Option<&Value>) -> bool {
    value.and_then(Value::as_array).is_some_and(|entries| {
        entries.len() <= 500
            && entries.iter().all(|entry| {
                entry
                    .as_str()
                    .is_some_and(|text| js::utf16_len(text) <= 400)
            })
    })
}

fn valid_folder_styles(value: Option<&Value>) -> bool {
    value.and_then(Value::as_object).is_some_and(|styles| {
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

fn valid_folder_order(value: Option<&Value>) -> bool {
    value.and_then(Value::as_object).is_some_and(|order| {
        order.len() <= 500
            && order
                .iter()
                .all(|(key, keys)| js::utf16_len(key) <= 400 && bounded_path_list(Some(keys)))
    })
}

/// A global highlighting rule (`validKeywordHighlight`).
fn valid_keyword_highlight(value: &Value) -> bool {
    let Some(rule) = value.as_object() else {
        return false;
    };
    let get = |key: &str| rule.get(key);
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
        && is_bool(get("caseSensitive"))
        && is_bool(get("wholeWord"))
        && get("regex").is_none_or(Value::is_boolean)
}
