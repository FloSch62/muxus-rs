//! Opening a host by a click or Enter, wherever hosts are listed or searched.
//! Port of `client/src/components/sidebar/open-host.ts`.
//!
//! Upstream's `openHost` decides and acts at once. Here the decision is [`open_host`], and
//! whoever calls carries it out: [`HostOpening::GoToTab`] with `state::tab_focus::go_to_tab`,
//! [`HostOpening::Connect`] with the session actions, [`HostOpening::ListSessions`] with the
//! menu of the host's sessions. `sessionsUnderSearch`, which measures the search field for
//! that menu, is the view's.

use crate::hosts::host_sessions::tabs_to_open;
use crate::hosts::managed::{ManagedHost, managed_host_display_name, managed_host_key};
use crate::sidebar::row_clicks::HostActivation;
use crate::state::tab_state::TerminalTab;

/// A host as opening it takes it: a saved one, or a destination that was only typed
/// (`OpenableHost`). Connecting to it is the caller's, by which of the two it is.
#[derive(Clone, Debug)]
pub enum OpenableHost {
    Saved(ManagedHost),
    Typed(String),
}

impl OpenableHost {
    /// The key its tabs go by.
    pub fn key(&self) -> String {
        match self {
            OpenableHost::Saved(host) => managed_host_key(host),
            OpenableHost::Typed(target) => format!("ssh:{target}"),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            OpenableHost::Saved(host) => managed_host_display_name(host),
            OpenableHost::Typed(target) => target,
        }
    }
}

pub fn saved_host(host: ManagedHost) -> OpenableHost {
    OpenableHost::Saved(host)
}

pub fn typed_host(target: impl Into<String>) -> OpenableHost {
    OpenableHost::Typed(target.into())
}

/// Where to list the open sessions, for a row too wide to list them beside it
/// (`HostActivation.position`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListPosition {
    pub top: f32,
    pub left: f32,
}

/// What of a gesture opening a host goes by (`OpenGesture`). Upstream picks these from
/// `HostActivation`; the two that 0.18 added, `plain` and `position`, are carried here
/// alone, since only opening reads them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct OpenGesture {
    /// Middle-click, Shift+Enter or Shift + double-click: open another session, never list the open ones.
    pub new_session: bool,
    /// The second click of a double-click.
    pub repeat: bool,
    /// An ordinary session, also where new terminals are sessions a server keeps: the entry
    /// beside "New Rex session".
    pub plain: bool,
    /// Where to list the open sessions, for a row too wide to list them beside it.
    pub position: Option<ListPosition>,
}

impl From<HostActivation> for OpenGesture {
    fn from(activation: HostActivation) -> Self {
        Self {
            new_session: activation.new_session,
            repeat: activation.repeat,
            ..Self::default()
        }
    }
}

/// What the + does.
pub const NEW_SESSION: OpenGesture = OpenGesture {
    new_session: true,
    repeat: false,
    plain: false,
    position: None,
};

/// The same for the entry beside "New Rex session".
pub const NEW_PLAIN_SESSION: OpenGesture = OpenGesture {
    plain: true,
    ..NEW_SESSION
};

/// What opening a host comes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostOpening {
    /// Its only session in this window: go to that tab, connecting it again if it had ended.
    GoToTab(String),
    /// It has several: list them.
    ListSessions,
    /// Start a session on it, an ordinary one if `plain`, whatever new terminals are.
    Connect { plain: bool },
    /// The second click of a double-click on a host with several sessions: the first one
    /// listed them already.
    Nothing,
}

impl HostOpening {
    /// What upstream's `openHost` returns: false when the sessions were listed instead.
    pub fn opened(&self) -> bool {
        matches!(self, HostOpening::GoToTab(_) | HostOpening::Connect { .. })
    }
}

/// Open a host by a click or Enter, wherever hosts are listed or searched: one with a
/// single session in this window goes to its tab, one with several lists them, and one
/// with none connects. Middle-click, Shift+Enter and the + always start another session.
///
/// `tabs` are the window's tabs, `host_key` the key the host's tabs go by
/// ([`OpenableHost::key`]).
pub fn open_host<'a>(
    tabs: impl IntoIterator<Item = &'a TerminalTab>,
    host_key: &str,
    gesture: OpenGesture,
) -> HostOpening {
    let open = if gesture.new_session {
        Vec::new()
    } else {
        tabs_to_open(tabs, host_key)
    };
    match open.as_slice() {
        [] => HostOpening::Connect {
            plain: gesture.plain,
        },
        // The second click of a double-click goes to the tab as well: the click has just
        // taken the keyboard from it.
        [only] => HostOpening::GoToTab(only.id.clone()),
        _ if gesture.repeat => HostOpening::Nothing,
        _ => HostOpening::ListSessions,
    }
}

/// What Shift+Enter asks of a host that has the keyboard.
pub const SHIFT_ENTER: HostActivation = HostActivation {
    new_session: true,
    repeat: false,
    clicks: Some(0),
    toggle_selection: false,
    extend_selection: true,
};

/// For the keys of a host's row or card: what to activate it with on Shift+Enter, and
/// nothing for any other key (`onShiftEnter`). `on_row` says the key went to the row itself
/// and not to a button inside it. Whoever gets an activation keeps the key from also
/// clicking the row.
pub fn shift_enter_activation(enter: bool, shift: bool, on_row: bool) -> Option<HostActivation> {
    (enter && shift && on_row).then_some(SHIFT_ENTER)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use muxus_core::protocol::LocalProfile;

    use super::*;
    use crate::hosts::test_support::ssh_host;
    use crate::model::{SessionProfile, ssh_profile};
    use crate::state::session_actions::{LaunchGuard, connect_managed_host, connect_target};
    use crate::state::tab_focus::go_to_tab;
    use crate::state::tabs::{IdGen, PaneTool, SessionSetEntry, TabPatch, TabStatus, TabsState};

    const CLICK: OpenGesture = OpenGesture {
        new_session: false,
        repeat: false,
        plain: false,
        position: None,
    };

    const DOUBLE_CLICK: OpenGesture = OpenGesture {
        repeat: true,
        ..CLICK
    };

    fn web() -> OpenableHost {
        saved_host(ManagedHost::ssh(ssh_host("web", None)))
    }

    /// A window that carries out what opening a host comes to, the way `openHost` does.
    struct Window {
        tabs: TabsState,
        guard: LaunchGuard,
        /// How often the sessions of a host were listed.
        listed: usize,
    }

    impl Window {
        fn new() -> Self {
            Self {
                tabs: TabsState::with_pane("pane-test", IdGen::sequential()),
                guard: LaunchGuard::default(),
                listed: 0,
            }
        }

        fn open_tab(&mut self, target: &str) -> String {
            self.tabs.open(ssh_profile(target), target)
        }

        fn open(&mut self, host: &OpenableHost, gesture: OpenGesture) -> bool {
            let opening = open_host(&self.tabs.tabs, &host.key(), gesture);
            match &opening {
                HostOpening::GoToTab(id) => go_to_tab(&mut self.tabs, id),
                HostOpening::ListSessions => self.listed += 1,
                HostOpening::Connect { .. } => {
                    let now = Instant::now();
                    match host {
                        OpenableHost::Saved(host) => {
                            connect_managed_host(&mut self.tabs, &mut self.guard, host, None, now);
                        }
                        OpenableHost::Typed(target) => {
                            connect_target(
                                &mut self.tabs,
                                &mut self.guard,
                                target,
                                target,
                                None,
                                now,
                            );
                        }
                    }
                }
                HostOpening::Nothing => {}
            }
            opening.opened()
        }

        fn active(&self) -> Option<&str> {
            self.tabs.active_id.as_deref()
        }
    }

    // opening a host

    #[test]
    fn goes_to_the_tab_of_its_only_session() {
        let mut window = Window::new();
        let only = window.open_tab("web");
        window.open_tab("db");
        assert!(window.open(&web(), CLICK));
        assert_eq!(window.active(), Some(only.as_str()));
        assert_eq!(window.tabs.tabs.len(), 2);
        assert_eq!(window.listed, 0);
    }

    #[test]
    fn connects_a_session_that_had_ended_again() {
        let mut window = Window::new();
        let only = window.open_tab("web");
        window.tabs.update(
            &only,
            TabPatch {
                status: Some(TabStatus::Closed),
                ..TabPatch::default()
            },
        );
        window.open(&web(), CLICK);
        assert_eq!(window.tabs.tabs.len(), 1);
        assert_eq!(window.tabs.tabs[0].status, TabStatus::Connecting);
    }

    #[test]
    fn lists_several_sessions_once_for_a_double_click() {
        let mut window = Window::new();
        window.open_tab("web");
        window.open_tab("web");
        let front = window.open_tab("db");
        assert!(!window.open(&web(), CLICK));
        assert!(!window.open(&web(), DOUBLE_CLICK));
        assert_eq!(window.listed, 1);
        assert_eq!(window.active(), Some(front.as_str()));
        assert_eq!(window.tabs.tabs.len(), 3);
    }

    #[test]
    fn leaves_the_panes_with_its_files_or_forwards_out_of_the_count() {
        let mut window = Window::new();
        let only = window.open_tab("web");
        window.tabs.open_pane(
            SessionSetEntry {
                profile: ssh_profile("web"),
                title: "web".into(),
                color: None,
            },
            Some(PaneTool::Files),
            None,
            None,
        );
        window.open_tab("db");
        assert!(window.open(&web(), CLICK));
        assert_eq!(window.active(), Some(only.as_str()));
        assert_eq!(window.listed, 0);

        // With only a file browser open, there is no session to go to yet.
        window.tabs.close(&only);
        window.open(&web(), CLICK);
        assert!(
            window
                .tabs
                .tabs
                .iter()
                .any(|tab| tab.title == "web" && tab.tool.is_none())
        );
    }

    #[test]
    fn starts_another_session_when_asked_to() {
        let mut window = Window::new();
        window.open_tab("web");
        assert_eq!(
            open_host(&window.tabs.tabs, &web().key(), NEW_SESSION),
            HostOpening::Connect { plain: false }
        );
        assert!(window.open(&web(), NEW_SESSION));
        assert_eq!(window.tabs.tabs.len(), 2);
        assert_eq!(window.listed, 0);
    }

    #[test]
    fn connects_a_host_that_has_no_session_and_a_double_click_goes_to_that_one() {
        let mut window = Window::new();
        window.open(&web(), CLICK);
        window.open(&web(), DOUBLE_CLICK);
        assert_eq!(window.tabs.tabs.len(), 1);
    }

    #[test]
    fn goes_to_the_tab_of_a_destination_that_was_only_typed_as_well() {
        let mut window = Window::new();
        let only = window.open_tab("ops@10.0.0.7");
        window.open_tab("db");
        let typed = typed_host("ops@10.0.0.7");
        assert_eq!(typed.name(), "ops@10.0.0.7");
        window.open(&typed, CLICK);
        assert_eq!(window.active(), Some(only.as_str()));
        assert_eq!(window.tabs.tabs.len(), 2);
    }

    /// Upstream opens the distribution as a saved host of the kind `wsl`, which the list of
    /// managed hosts here does not have; the decision is the same by the key of its row.
    #[test]
    fn goes_to_the_terminal_of_a_wsl_distribution_instead_of_opening_another() {
        let mut window = Window::new();
        let ubuntu = SessionProfile::Local(LocalProfile {
            shell: Some("wsl.exe".into()),
            args: Some(vec!["-d".into(), "Ubuntu".into()]),
            ..LocalProfile::default()
        });
        assert_eq!(
            open_host(&window.tabs.tabs, "wsl:ubuntu", CLICK),
            HostOpening::Connect { plain: false }
        );
        let only = window.tabs.open(ubuntu, "Ubuntu");
        window.open_tab("db");
        assert_eq!(
            open_host(&window.tabs.tabs, "wsl:ubuntu", CLICK),
            HostOpening::GoToTab(only)
        );
    }

    // Not in the TypeScript tests.

    #[test]
    fn asks_for_an_ordinary_session_from_the_entry_beside_new_rex_session() {
        let mut window = Window::new();
        window.open_tab("web");
        assert_eq!(
            open_host(&window.tabs.tabs, &web().key(), NEW_PLAIN_SESSION),
            HostOpening::Connect { plain: true }
        );
        assert_eq!(
            open_host(
                &window.tabs.tabs,
                "ssh:db",
                OpenGesture {
                    plain: true,
                    ..CLICK
                }
            ),
            HostOpening::Connect { plain: true }
        );
    }

    #[test]
    fn takes_from_an_activation_what_opening_goes_by() {
        let double_click = HostActivation {
            repeat: true,
            clicks: Some(2),
            ..HostActivation::default()
        };
        assert_eq!(OpenGesture::from(double_click), DOUBLE_CLICK);
        assert_eq!(OpenGesture::from(SHIFT_ENTER), NEW_SESSION);
    }

    #[test]
    fn names_a_saved_host_as_the_sidebar_does() {
        assert_eq!(web().key(), "ssh:web");
        assert_eq!(web().name(), "web");
        assert_eq!(typed_host("ops@10.0.0.7").key(), "ssh:ops@10.0.0.7");
    }

    // Shift+Enter on a host

    #[test]
    fn asks_for_another_session() {
        let activation = shift_enter_activation(true, true, true).expect("an activation");
        assert!(activation.new_session);
        assert_eq!(activation, SHIFT_ENTER);
    }

    #[test]
    fn leaves_enter_alone_and_the_buttons_inside_the_row() {
        assert_eq!(shift_enter_activation(true, false, true), None);
        assert_eq!(shift_enter_activation(true, true, false), None);
        assert_eq!(shift_enter_activation(false, true, true), None);
    }
}
