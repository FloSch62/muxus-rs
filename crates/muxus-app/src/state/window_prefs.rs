//! The window's preferences of v0.18.0, read from and written to the stored preferences under
//! the names the views use. The keys and their defaults are the Electron app's
//! (`PrefsState`), so both apps keep seeing each other's choice.

use muxus_store::prefs::PrefsState;
use muxus_store::prefs::appearance::{DarkTheme, LightTheme};

use super::pane_actions::KeptTabCloseAction;

/// `groupTabs`: one tab strip for all panes, with a layout for each group of tabs. On unless
/// it was turned off.
pub fn group_tabs(prefs: &PrefsState) -> bool {
    prefs.group_tabs
}

pub fn set_group_tabs(prefs: &mut PrefsState, on: bool) {
    prefs.group_tabs = on;
}

/// `sidebarRailPinned`: the rail shows the names beside its icons. Off unless it was pinned.
pub fn sidebar_rail_pinned(prefs: &PrefsState) -> bool {
    prefs.sidebar_rail_pinned
}

pub fn set_sidebar_rail_pinned(prefs: &mut PrefsState, on: bool) {
    prefs.sidebar_rail_pinned = on;
}

/// `sourceControlEnabled`: source control has a place on the rail. On unless it was turned off.
pub fn source_control_enabled(prefs: &PrefsState) -> bool {
    prefs.source_control_enabled
}

/// `keptTabCloseAction`: what closing the tab of a terminal its server keeps does: it asks
/// unless leaving or ending was chosen for good.
pub fn kept_tab_close_action(prefs: &PrefsState) -> KeptTabCloseAction {
    prefs.kept_tab_close_action
}

/// `lightTheme`: the theme the window wears in the light mode, by its id (`light` unless
/// another was chosen).
pub fn light_theme(prefs: &PrefsState) -> &'static str {
    prefs.light_theme.id()
}

/// `darkTheme`: the same for the dark mode (`dark`).
pub fn dark_theme(prefs: &PrefsState) -> &'static str {
    prefs.dark_theme.id()
}

/// Chooses the light mode's theme by its id; an id that names no light theme changes nothing.
pub fn set_light_theme(prefs: &mut PrefsState, id: &str) {
    if let Some(theme) = LightTheme::parse(id) {
        prefs.light_theme = theme;
    }
}

/// Chooses the dark mode's theme by its id; an id that names no dark theme changes nothing.
pub fn set_dark_theme(prefs: &mut PrefsState, id: &str) {
    if let Some(theme) = DarkTheme::parse(id) {
        prefs.dark_theme = theme;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn stored(prefs: &PrefsState, key: &str) -> Value {
        serde_json::to_value(prefs).unwrap()[key].clone()
    }

    #[test]
    fn the_themes_of_the_two_modes_are_kept_under_the_clients_keys() {
        let mut prefs = PrefsState::default();
        assert_eq!((light_theme(&prefs), dark_theme(&prefs)), ("light", "dark"));
        set_light_theme(&mut prefs, "cloud");
        set_dark_theme(&mut prefs, "fjord");
        assert_eq!(
            (light_theme(&prefs), dark_theme(&prefs)),
            ("cloud", "fjord")
        );
        assert_eq!(stored(&prefs, "lightTheme"), json!("cloud"));
        assert_eq!(stored(&prefs, "darkTheme"), json!("fjord"));
        // A theme of the other mode, or none at all, is no choice.
        set_light_theme(&mut prefs, "nord");
        set_dark_theme(&mut prefs, "paper");
        assert_eq!(
            (light_theme(&prefs), dark_theme(&prefs)),
            ("cloud", "fjord")
        );
    }

    #[test]
    fn closing_a_kept_tab_asks_unless_a_choice_was_stored() {
        let mut prefs = PrefsState::default();
        assert_eq!(kept_tab_close_action(&prefs), KeptTabCloseAction::Ask);
        for (choice, action) in [
            ("detach", KeptTabCloseAction::Detach),
            ("end", KeptTabCloseAction::End),
            ("ask", KeptTabCloseAction::Ask),
        ] {
            prefs.kept_tab_close_action = serde_json::from_value(json!(choice)).unwrap();
            assert_eq!(kept_tab_close_action(&prefs), action);
            assert_eq!(stored(&prefs, "keptTabCloseAction"), json!(choice));
        }
    }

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
        assert_eq!(stored(&prefs, "groupTabs"), json!(false));
        assert_eq!(stored(&prefs, "sidebarRailPinned"), json!(true));
    }
}
