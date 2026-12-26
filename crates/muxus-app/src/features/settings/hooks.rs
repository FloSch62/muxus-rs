//! What the settings ask of the rest of the app. Some settings rows open
//! things that live in the main window (the log viewer, the session import
//! dialogs) or in the desktop shell (the in-app updater, link handlers); the
//! app registers them here with [`set_settings_hooks`]. A row whose hook is
//! missing says so in a toast instead of doing nothing.

use std::collections::HashSet;
use std::rc::Rc;

use muxus_core::api::DesktopUpdateState;
use muxus_ui::gpui_kit::{AnyElement, App, Global, Window};

/// Where hosts come from in the Backup & import section's import buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionImportSource {
    MobaXterm,
    SecureCrt,
}

pub type Hook = Rc<dyn Fn(&mut Window, &mut App)>;
pub type ImportHook = Rc<dyn Fn(SessionImportSource, &mut Window, &mut App)>;
pub type UpdateStateHook = Rc<dyn Fn(&App) -> Option<DesktopUpdateState>>;
pub type OpenWorkspacesHook = Rc<dyn Fn(&mut App) -> HashSet<String>>;
pub type AppHook = Rc<dyn Fn(&mut App)>;
pub type ElementHook = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// The app's side of the settings (see the module docs).
#[derive(Clone, Default)]
pub struct SettingsHooks {
    /// About → Troubleshooting → View logs (`setLogViewerOpen(true)`).
    pub open_log_viewer: Option<Hook>,
    /// Backup & import → Import from MobaXterm / SecureCRT.
    pub import_sessions: Option<ImportHook>,
    /// The in-app updater (`DesktopUpdateControls.tsx`); without it About
    /// shows the plain update check.
    pub desktop_update: Option<DesktopUpdateHooks>,
    /// Backup & import → Restore: the workspaces open in a window right now, which a
    /// restore leaves as they are (`openWorkspaceIds`). Without it none counts as open.
    pub open_workspace_ids: Option<OpenWorkspacesHook>,
    /// After a restore wrote workspaces: every window reads their list again
    /// (`announceWorkspaceCatalogChange`).
    pub workspaces_changed: Option<AppHook>,
    /// Sidebar & files → Downloaded for checking: what checking SR configs keeps on this
    /// computer, drawn by the editor (`SrLanguageDownloads`). Without it the row says
    /// that it could not be read.
    pub sr_language_downloads: Option<ElementHook>,
}

/// The desktop shell's updater: its state and the actions the About page offers.
#[derive(Clone)]
pub struct DesktopUpdateHooks {
    pub state: UpdateStateHook,
    pub check: Hook,
    pub download: Hook,
    /// Restart to install a downloaded update (asked for first).
    pub install: Hook,
    pub open_store: Hook,
}

impl Global for SettingsHooks {}

/// Register the app's hooks (replacing earlier ones).
pub fn set_settings_hooks(hooks: SettingsHooks, cx: &mut App) {
    cx.set_global(hooks);
}

pub fn settings_hooks(cx: &App) -> SettingsHooks {
    cx.try_global::<SettingsHooks>()
        .cloned()
        .unwrap_or_default()
}
