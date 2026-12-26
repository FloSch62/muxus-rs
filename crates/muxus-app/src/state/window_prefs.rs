//! The window's preferences of v0.18.0 that the stored preferences have no field for yet. They
//! are read from and written to the keys the Electron app uses, which the stored preferences
//! carry along unread (`PrefsState::extra`), so both apps keep seeing each other's choice.

use muxus_store::prefs::PrefsState;
use serde_json::Value;

fn flag(prefs: &PrefsState, key: &str, default: bool) -> bool {
    prefs
        .extra
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn set_flag(prefs: &mut PrefsState, key: &str, on: bool) {
    prefs.extra.insert(key.to_owned(), Value::Bool(on));
}

/// `groupTabs`: one tab strip for all panes, with a layout for each group of tabs. On unless
/// it was turned off.
pub fn group_tabs(prefs: &PrefsState) -> bool {
    flag(prefs, "groupTabs", true)
}

pub fn set_group_tabs(prefs: &mut PrefsState, on: bool) {
    set_flag(prefs, "groupTabs", on);
}

/// `sidebarRailPinned`: the rail shows the names beside its icons. Off unless it was pinned.
pub fn sidebar_rail_pinned(prefs: &PrefsState) -> bool {
    flag(prefs, "sidebarRailPinned", false)
}

pub fn set_sidebar_rail_pinned(prefs: &mut PrefsState, on: bool) {
    set_flag(prefs, "sidebarRailPinned", on);
}

/// `sourceControlEnabled`: source control has a place on the rail. On unless it was turned off.
pub fn source_control_enabled(prefs: &PrefsState) -> bool {
    flag(prefs, "sourceControlEnabled", true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_defaults_of_the_client_and_what_was_stored() {
        let mut prefs = PrefsState::default();
        assert!(group_tabs(&prefs));
        assert!(!sidebar_rail_pinned(&prefs));
        assert!(source_control_enabled(&prefs));
        set_group_tabs(&mut prefs, false);
        set_sidebar_rail_pinned(&mut prefs, true);
        assert!(!group_tabs(&prefs));
        assert!(sidebar_rail_pinned(&prefs));
        // The keys are the Electron app's.
        assert_eq!(prefs.extra.get("groupTabs"), Some(&Value::Bool(false)));
        assert_eq!(
            prefs.extra.get("sidebarRailPinned"),
            Some(&Value::Bool(true))
        );
    }
}
