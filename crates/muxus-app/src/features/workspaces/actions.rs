//! `client/src/workspace-actions.ts`: what the workspace dialog and the menu
//! of the workspace's name in the top bar have in common, as far as it is
//! words and decisions: the name a question offers, what its answer comes to,
//! and what a click on a workspace outside the dialog does. The window
//! carries the steps out (`ui/top_bar.rs`).

use muxus_core::api::WorkspaceSummary;
use muxus_core::js::js_trim;

use super::list::next_workspace_name;
use crate::state::tabs::{TabStatus, TerminalTab};

/// How many workspaces the menu of the workspace's name lists, the ones used
/// last first (`LISTED_WORKSPACES` of `WorkspaceMenu.tsx`).
pub const LISTED_WORKSPACES: usize = 8;

/// What a name is asked for (`WorkspaceNameAction`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceNameAction {
    /// The window's layout under a new name.
    SaveAs,
    /// A new workspace in a window of its own.
    NewWindow,
    Rename {
        id: String,
        previous_name: String,
    },
}

/// The question that asks for the name (`askWorkspaceName`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameQuestion {
    pub title: String,
    pub label: &'static str,
    pub initial_value: String,
    pub confirm_label: &'static str,
}

/// What the window does with a name (`nameWorkspace`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NamedWorkspace {
    NewWindow { name: String },
    SaveAs { name: String },
    Rename { id: String, name: String },
}

impl WorkspaceNameAction {
    /// `WORKSPACE_NAME_CONFIRM`.
    pub fn confirm_label(&self) -> &'static str {
        match self {
            WorkspaceNameAction::NewWindow => "Create",
            WorkspaceNameAction::SaveAs => "Save",
            WorkspaceNameAction::Rename { .. } => "Rename",
        }
    }

    /// The name offered for what the action makes or renames
    /// (`suggestedWorkspaceName`).
    pub fn suggested_name(&self, active_name: &str, workspaces: &[WorkspaceSummary]) -> String {
        match self {
            WorkspaceNameAction::Rename { previous_name, .. } => previous_name.clone(),
            WorkspaceNameAction::SaveAs => format!("{active_name} copy"),
            WorkspaceNameAction::NewWindow => next_workspace_name(workspaces),
        }
    }

    pub fn question(&self, active_name: &str, workspaces: &[WorkspaceSummary]) -> NameQuestion {
        NameQuestion {
            title: match self {
                WorkspaceNameAction::Rename { previous_name, .. } => {
                    format!("Rename “{previous_name}”")
                }
                WorkspaceNameAction::SaveAs => format!("Save a copy of “{active_name}”"),
                WorkspaceNameAction::NewWindow => "New workspace".to_owned(),
            },
            label: "Workspace name",
            initial_value: self.suggested_name(active_name, workspaces),
            confirm_label: self.confirm_label(),
        }
    }

    /// What the answer comes to: nothing when the question was dismissed or
    /// no name was given.
    pub fn answered(&self, name: Option<&str>) -> Option<NamedWorkspace> {
        let name = js_trim(name?).to_owned();
        if name.is_empty() {
            return None;
        }
        Some(match self {
            WorkspaceNameAction::NewWindow => NamedWorkspace::NewWindow { name },
            WorkspaceNameAction::SaveAs => NamedWorkspace::SaveAs { name },
            WorkspaceNameAction::Rename { id, .. } => NamedWorkspace::Rename {
                id: id.clone(),
                name,
            },
        })
    }
}

impl NamedWorkspace {
    /// What is said once it is done (the toasts of `nameWorkspace`); the one
    /// about the new window is a notice, the others report a success.
    pub fn done_message(&self) -> String {
        match self {
            NamedWorkspace::NewWindow { name } => {
                format!("Creating workspace “{name}” in a new window.")
            }
            NamedWorkspace::SaveAs { name } => format!("Saved workspace “{name}”."),
            NamedWorkspace::Rename { name, .. } => format!("Renamed workspace to “{name}”."),
        }
    }
}

/// The sessions that end when another workspace takes the place of these tabs
/// (`liveSessionCount`).
pub fn live_session_count(tabs: &[TerminalTab]) -> usize {
    tabs.iter()
        .filter(|tab| {
            tab.profile.is_some()
                && matches!(tab.status, TabStatus::Connected | TabStatus::Connecting)
        })
        .count()
}

/// `endsSessions`.
pub fn ends_sessions(count: usize) -> String {
    format!(
        "This ends {count} live or connecting session{}.",
        if count == 1 { "" } else { "s" }
    )
}

/// What a click on a workspace outside the dialog comes to (`switchWorkspace`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceSwitch {
    /// It is the one this window shows.
    Stay,
    /// Another window shows it and came forward (`showWorkspaceWindow`).
    Shown { message: String },
    /// Sessions would end: ask first.
    Ask {
        title: String,
        description: String,
        confirm_label: &'static str,
    },
    /// Put it in the place of what this window shows (`openWorkspaceHere`).
    Open,
}

/// Decide what opening `workspace` from outside the dialog does.
/// `focus_window` asks the window that shows a workspace to come forward and
/// says whether one does (`focusOpenWorkspace`); it is not asked about the
/// workspace this window shows.
pub fn switch_workspace(
    workspace: &WorkspaceSummary,
    active_id: Option<&str>,
    tabs: &[TerminalTab],
    focus_window: impl FnOnce(&str) -> bool,
) -> WorkspaceSwitch {
    if active_id == Some(workspace.id.as_str()) {
        return WorkspaceSwitch::Stay;
    }
    if focus_window(&workspace.id) {
        return WorkspaceSwitch::Shown {
            message: format!("Switched to the window showing “{}”.", workspace.name),
        };
    }
    match live_session_count(tabs) {
        0 => WorkspaceSwitch::Open,
        ending => WorkspaceSwitch::Ask {
            title: format!("Open “{}”?", workspace.name),
            description: ends_sessions(ending),
            confirm_label: "Open",
        },
    }
}

/// What is said once a workspace is open here (`openWorkspaceHere`).
pub fn opened_message(name: &str) -> String {
    format!("Opened workspace “{name}”.")
}

/// `tests/unit/client/workspace-actions.test.ts`. The TypeScript tests answer
/// the questions of a dialog store and watch mocked persistence calls; here
/// the same cases read what the question says and what its answer comes to,
/// and the window's test (`ui/shell_tests.rs`, `bars`) carries them out
/// against the backend.
#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::model::ssh_profile;
    use crate::state::tabs::TabsState;

    fn workspace(id: &str, name: &str) -> WorkspaceSummary {
        WorkspaceSummary {
            id: id.into(),
            name: name.into(),
            is_locked: false,
            is_startup: false,
            created_at: "2026-01-01T00:00:00.000Z".into(),
            updated_at: "2026-01-01T00:00:00.000Z".into(),
            last_opened_at: None,
        }
    }

    fn lab() -> WorkspaceSummary {
        workspace("lab", "Lab")
    }

    fn night() -> WorkspaceSummary {
        workspace("night", "Night")
    }

    /// `openSession`: one connected SSH session.
    fn open_session() -> TabsState {
        let mut tabs = TabsState::default();
        let id = tabs.open(ssh_profile("web-01"), "web-01");
        tabs.tabs
            .iter_mut()
            .find(|tab| tab.id == id)
            .unwrap()
            .status = TabStatus::Connected;
        tabs
    }

    #[test]
    fn asks_first_when_sessions_would_end() {
        let tabs = open_session();
        assert_eq!(
            switch_workspace(&night(), Some("lab"), &tabs.tabs, |_| false),
            WorkspaceSwitch::Ask {
                title: "Open “Night”?".into(),
                description: "This ends 1 live or connecting session.".into(),
                confirm_label: "Open",
            }
        );
        // A session that is still connecting ends too; a closed one and a blank tab do not.
        let mut tabs = open_session();
        let connecting = tabs.open(ssh_profile("web-02"), "web-02");
        let closed = tabs.open(ssh_profile("db-01"), "db-01");
        tabs.open_empty();
        for tab in &mut tabs.tabs {
            if tab.id == connecting {
                tab.status = TabStatus::Connecting;
            } else if tab.id == closed {
                tab.status = TabStatus::Closed;
            }
        }
        assert_eq!(live_session_count(&tabs.tabs), 2);
        assert_eq!(ends_sessions(2), "This ends 2 live or connecting sessions.");
    }

    #[test]
    fn opens_at_once_when_nothing_would_end() {
        assert_eq!(
            switch_workspace(&night(), Some("lab"), &[], |_| false),
            WorkspaceSwitch::Open
        );
        // A window that shows no saved workspace opens one the same way.
        assert_eq!(
            switch_workspace(&night(), None, &[], |_| false),
            WorkspaceSwitch::Open
        );
    }

    #[test]
    fn leaves_the_open_one_alone_and_goes_to_the_window_that_shows_another() {
        let tabs = open_session();
        let asked = Cell::new(0);
        let focus = |shown: bool| {
            let asked = &asked;
            move |_: &str| {
                asked.set(asked.get() + 1);
                shown
            }
        };
        assert_eq!(
            switch_workspace(&lab(), Some("lab"), &tabs.tabs, focus(true)),
            WorkspaceSwitch::Stay
        );
        assert_eq!(asked.get(), 0);
        assert_eq!(
            switch_workspace(&night(), Some("lab"), &tabs.tabs, focus(true)),
            WorkspaceSwitch::Shown {
                message: "Switched to the window showing “Night”.".into()
            }
        );
        assert_eq!(asked.get(), 1);
    }

    #[test]
    fn saves_a_copy_under_the_name_given_and_nothing_when_dismissed() {
        let action = WorkspaceNameAction::SaveAs;
        let question = action.question("Lab", &[lab(), night()]);
        assert_eq!(question.title, "Save a copy of “Lab”");
        assert_eq!(question.label, "Workspace name");
        assert_eq!(question.initial_value, "Lab copy");
        assert_eq!(question.confirm_label, "Save");
        assert_eq!(action.answered(None), None);
        assert_eq!(action.answered(Some("  ")), None);
        let named = action.answered(Some("Lab 2")).unwrap();
        assert_eq!(
            named,
            NamedWorkspace::SaveAs {
                name: "Lab 2".into()
            }
        );
        assert_eq!(named.done_message(), "Saved workspace “Lab 2”.");
    }

    #[test]
    fn starts_a_rename_from_the_present_name() {
        let action = WorkspaceNameAction::Rename {
            id: "lab".into(),
            previous_name: "Lab".into(),
        };
        let question = action.question("Lab", &[lab(), night()]);
        assert_eq!(question.title, "Rename “Lab”");
        assert_eq!(question.initial_value, "Lab");
        assert_eq!(question.confirm_label, "Rename");
        let named = action.answered(Some("Laboratory")).unwrap();
        assert_eq!(
            named,
            NamedWorkspace::Rename {
                id: "lab".into(),
                name: "Laboratory".into()
            }
        );
        assert_eq!(named.done_message(), "Renamed workspace to “Laboratory”.");
    }

    /// `suggestedWorkspaceName` and `WORKSPACE_NAME_CONFIRM` for a new workspace.
    #[test]
    fn offers_the_next_free_name_for_a_new_workspace() {
        let action = WorkspaceNameAction::NewWindow;
        let taken = [workspace("a", "Workspace 1"), workspace("b", "workspace 2")];
        let question = action.question("Lab", &taken);
        assert_eq!(question.title, "New workspace");
        assert_eq!(question.initial_value, "Workspace 3");
        assert_eq!(question.confirm_label, "Create");
        assert_eq!(
            action.answered(Some("Night shift")).unwrap().done_message(),
            "Creating workspace “Night shift” in a new window."
        );
        assert_eq!(opened_message("Night"), "Opened workspace “Night”.");
    }
}
