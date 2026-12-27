//! `components/RexSection.tsx`: the page of Rex & tmux.

use muxus_store::prefs::state::{KeptTabCloseAction, NewTerminalKind, RexOpenLinks};
use muxus_ui::gpui_kit::{AnyElement, Context, IntoElement, Window};
use muxus_ui::theme::ActiveTheme;

use super::kit::{group, page, secondary_text};
use super::window::SettingsWindow;

/// `RowSelect`'s own width.
const SELECT_WIDTH: f32 = 220.;

/// `NEW_TERMINAL_OPTIONS`.
const NEW_TERMINAL_OPTIONS: [(NewTerminalKind, &str, &str); 4] = [
    (NewTerminalKind::Normal, "normal", "Normal"),
    (NewTerminalKind::Rex, "rex", "Rex sessions, where available"),
    (
        NewTerminalKind::Tmux,
        "tmux",
        "tmux sessions, where available",
    ),
    (NewTerminalKind::Ask, "ask", "Ask"),
];

/// `KEPT_TAB_CLOSE_OPTIONS`.
const KEPT_TAB_CLOSE_OPTIONS: [(KeptTabCloseAction, &str, &str); 3] = [
    (KeptTabCloseAction::Ask, "ask", "Ask every time"),
    (KeptTabCloseAction::Detach, "detach", "Detach"),
    (KeptTabCloseAction::End, "end", "End terminal"),
];

/// `REX_OPEN_LINK_OPTIONS`.
const REX_OPEN_LINK_OPTIONS: [(RexOpenLinks, &str, &str); 3] = [
    (RexOpenLinks::Ask, "ask", "Ask first"),
    (RexOpenLinks::Open, "open", "Open in the browser"),
    (RexOpenLinks::Never, "never", "Never"),
];

/// The options of a select as it takes them, and the one that is chosen.
fn options<T: Copy + PartialEq>(
    all: &[(T, &'static str, &'static str)],
    chosen: T,
) -> (Vec<(String, String)>, &'static str) {
    let value = all
        .iter()
        .find(|(option, _, _)| *option == chosen)
        .map_or("", |(_, value, _)| *value);
    let list = all
        .iter()
        .map(|(_, value, text)| (value.to_string(), text.to_string()))
        .collect();
    (list, value)
}

/// The option a select handed back by its value.
fn picked<T: Copy>(all: &[(T, &'static str, &'static str)], value: &str) -> Option<T> {
    all.iter()
        .find(|(_, known, _)| *known == value)
        .map(|(option, _, _)| *option)
}

impl SettingsWindow {
    pub fn rex(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let prefs = self.prefs(cx).clone();

        let (list, value) = options(&NEW_TERMINAL_OPTIONS, prefs.new_terminals);
        let new_terminals = self.select_row(
            &theme,
            "New terminals",
            Some("Rex and tmux start a new session where available and open a normal terminal elsewhere. Ask opens a normal terminal and lets you choose the kind from the + on a row."),
            "settings-new-terminals",
            SELECT_WIDTH,
            list,
            value,
            cx,
            |this, value, _, cx| {
                if let Some(kind) = picked(&NEW_TERMINAL_OPTIONS, &value) {
                    this.set_prefs(cx, |p| p.new_terminals = kind);
                }
            },
        );
        let (list, value) = options(&KEPT_TAB_CLOSE_OPTIONS, prefs.kept_tab_close_action);
        let close_button = self.select_row(
            &theme,
            "Close button on tabs and panes",
            Some("Choose what × does in Rex and tmux. Detach leaves the terminal running. End terminal stops just that terminal for everyone."),
            "settings-kept-tab-close",
            SELECT_WIDTH,
            list,
            value,
            cx,
            |this, value, _, cx| {
                if let Some(action) = picked(&KEPT_TAB_CLOSE_OPTIONS, &value) {
                    this.set_prefs(cx, |p| p.kept_tab_close_action = action);
                }
            },
        );
        let sessions = group("Sessions")
            .row(self.switch_row(
                &theme,
                "settings-rex-stay-connected",
                "Monitor Rex and tmux on all listed hosts",
                Some("Keep SSH connections open in the background, even after the last tab closes. By default, Muxus shows the last known sessions. To monitor just one host, right-click it in the sidebar."),
                prefs.rex_stay_connected,
                |p, value| p.rex_stay_connected = value,
            ))
            .row(new_terminals)
            .row(close_button)
            .row(self.switch_row(
                &theme,
                "settings-confirm-rex-end",
                "Confirm before ending a Rex or tmux session or terminal",
                Some("Ask before stopping programs on the host, including when × is set to End terminal. With Ask every time, choosing End terminal confirms the action."),
                prefs.confirm_rex_end,
                |p, value| p.confirm_rex_end = value,
            ))
            .render(&theme);

        let (list, value) = options(&REX_OPEN_LINK_OPTIONS, prefs.rex_open_links);
        let links = self.select_row(
            &theme,
            "Links programs ask to open",
            Some("A program in a Rex terminal can ask for a link to be opened on this computer, with rex open or as its browser: the sign-in page of a command-line tool, the address of a server it started. Ask first shows the link and where it leads before the browser opens. A port of a far host the link needs is forwarded to this computer for it. Never tells the program that it was not opened."),
            "settings-rex-open-links",
            SELECT_WIDTH,
            list,
            value,
            cx,
            |this, value, _, cx| {
                if let Some(links) = picked(&REX_OPEN_LINK_OPTIONS, &value) {
                    this.set_prefs(cx, |p| p.rex_open_links = links);
                }
            },
        );
        let opening = group("Opening links").row(links).render(&theme);

        page(
            &theme,
            "Rex & tmux",
            Some(secondary_text(
                &theme,
                "Detach from a terminal to keep it running on its host and reconnect from any client.",
            )),
            vec![sessions, opening],
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_option_is_found_again_by_the_value_its_select_hands_back() {
        for (kind, value, _) in NEW_TERMINAL_OPTIONS {
            assert_eq!(picked(&NEW_TERMINAL_OPTIONS, value), Some(kind));
            assert_eq!(options(&NEW_TERMINAL_OPTIONS, kind).1, value);
        }
        for (action, value, _) in KEPT_TAB_CLOSE_OPTIONS {
            assert_eq!(picked(&KEPT_TAB_CLOSE_OPTIONS, value), Some(action));
            assert_eq!(options(&KEPT_TAB_CLOSE_OPTIONS, action).1, value);
        }
        for (links, value, _) in REX_OPEN_LINK_OPTIONS {
            assert_eq!(picked(&REX_OPEN_LINK_OPTIONS, value), Some(links));
            assert_eq!(options(&REX_OPEN_LINK_OPTIONS, links).1, value);
        }
        assert_eq!(picked(&NEW_TERMINAL_OPTIONS, "other"), None);
        // The lists are the client's, in its order.
        let texts: Vec<&str> = NEW_TERMINAL_OPTIONS.iter().map(|option| option.2).collect();
        assert_eq!(
            texts,
            [
                "Normal",
                "Rex sessions, where available",
                "tmux sessions, where available",
                "Ask"
            ]
        );
        let texts: Vec<&str> = KEPT_TAB_CLOSE_OPTIONS
            .iter()
            .map(|option| option.2)
            .collect();
        assert_eq!(texts, ["Ask every time", "Detach", "End terminal"]);
        let texts: Vec<&str> = REX_OPEN_LINK_OPTIONS
            .iter()
            .map(|option| option.2)
            .collect();
        assert_eq!(texts, ["Ask first", "Open in the browser", "Never"]);
    }
}
