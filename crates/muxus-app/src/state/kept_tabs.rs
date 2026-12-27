//! The tab store as the canvas of tmux (`rexTabs`, `rexTargetOn` and `rexProfile` of
//! `client/src/rex-tabs.ts`, for tmux).
//!
//! The rules that open tmux sessions (`features::tmux::plan`) are written over a
//! [`TmuxCanvas`]: here it is, on [`TabsState`]. A tab attached to a pane has a profile with
//! a kept target of kind `tmux`, which is all that says so: [`tmux_target`] reads it for a
//! host.
//!
//! A window of tmux becomes splits as `docs/parity/tmux.md` tells: with a strip on every
//! pane the plan splits the pane in focus to the right for a row and down for a column, the
//! first part stays where it was and the split takes the first part's share
//! ([`TmuxCanvas::split`]); with the one shared strip each pane is a tab and the tree is laid
//! out as it is ([`TmuxCanvas::show_together`]).
//!
//! The page of a pane that is still to be filled is what opens sessions over it
//! (`state::new_pane`). Everything else a window does with the sessions servers keep is the
//! Rex hub's (`features::rex`).
// stage B: the page opens its sessions through the hub as the lists do, and this canvas
// goes with that.

use muxus_core::protocol::{LocalProfile, SessionProfile};
use muxus_core::wsl::wsl_launch;
use muxus_session::tmux::terminal::TmuxTarget;

use crate::features::tmux::plan::{self, TabShell, Tiled, TmuxCanvas, TmuxTab};
use crate::features::tmux::records::ListedHost;
use crate::state::tab_groups::SplitRequest;
use crate::state::tab_state::{SessionSetEntry, TabPatch, TabsState, TerminalTab};
use crate::state::workspace_layout::{PaneDirection, parent_split};

/// The distribution a local tab's shell runs in (`tabWslDistribution`): the one its launch
/// names, or for plain `wsl.exe` the default one, which the server names once the tab is
/// open. None for a tab that is no shell of WSL.
fn wsl_distribution(tab: &TerminalTab) -> Option<Option<String>> {
    let Some(SessionProfile::Local(local)) = &tab.profile else {
        return None;
    };
    let launch = wsl_launch(
        local.shell.as_deref(),
        local.args.as_deref().unwrap_or_default(),
    )?;
    Some(
        launch
            .distribution
            .or_else(|| tab.wsl.as_ref().map(|wsl| wsl.distribution.clone())),
    )
}

fn shell_of(wsl: &Option<Option<String>>) -> TabShell<'_> {
    match wsl {
        None => TabShell::ThisComputer,
        Some(distribution) => TabShell::Wsl(distribution.as_deref()),
    }
}

/// The pane of `host`'s tmux a tab is attached to, or none for any other tab
/// (`rexTargetOn`, for tmux).
pub fn tmux_target(tab: &TerminalTab, host: &ListedHost) -> Option<TmuxTarget> {
    let wsl = wsl_distribution(tab);
    plan::tmux_target_on(tab.profile.as_ref(), shell_of(&wsl), host)
}

/// The profile of a tab attached to a pane `host`'s tmux keeps (`rexProfile`): the host's
/// own with the pane as its environment, and for a WSL distribution the launch of its shell
/// (`wslProfile`). None for a host whose record holds no profile a session can open.
pub fn profile_on(host: &ListedHost, target: &TmuxTarget) -> Option<SessionProfile> {
    match host.wsl() {
        Some(distribution) => Some(SessionProfile::Local(LocalProfile {
            shell: Some("wsl.exe".into()),
            args: Some(vec!["-d".into(), distribution.into()]),
            environment: Some(target.environment()),
            ..LocalProfile::default()
        })),
        None => plan::tmux_profile(host, target),
    }
}

impl TmuxCanvas for TabsState {
    fn tmux_tabs(&self, host: &ListedHost) -> Vec<TmuxTab> {
        self.tabs
            .iter()
            .filter_map(|tab| {
                Some(TmuxTab {
                    id: tab.id.clone(),
                    pane: tab.pane_id.clone(),
                    target: tmux_target(tab, host)?,
                })
            })
            .collect()
    }

    /// Nothing opens, and the id is empty, for a host whose record holds no profile a
    /// session can open.
    fn open(&mut self, host: &ListedHost, target: TmuxTarget, title: String) -> String {
        let Some(profile) = profile_on(host, &target) else {
            return String::new();
        };
        let id = TabsState::open(self, profile, title);
        if let Some(color) = host.color().filter(|color| !color.is_empty()) {
            self.update(
                &id,
                TabPatch {
                    color: Some(Some(color.to_owned())),
                    ..TabPatch::default()
                },
            );
        }
        id
    }

    fn activate(&mut self, tab: &str) {
        TabsState::activate(self, tab);
    }

    fn active_tab(&self) -> Option<String> {
        self.active_id.clone()
    }

    fn active_pane(&self) -> String {
        self.active_pane_id.clone()
    }

    fn focus_pane(&mut self, pane: &str) {
        TabsState::focus_pane(self, pane);
    }

    fn pane_of(&self, tab: &str) -> Option<String> {
        self.tab(tab).map(|tab| tab.pane_id.clone())
    }

    fn split(
        &mut self,
        pane: &str,
        direction: PaneDirection,
        ratio: Option<f64>,
    ) -> Option<String> {
        let added = TabsState::split(self, pane, direction)?;
        let split = parent_split(&self.root, &added).map(|(split, _)| split.id.clone());
        if let (Some(split), Some(ratio)) = (split, ratio) {
            self.resize_split(&split, ratio);
        }
        Some(added)
    }

    fn shared_strip(&self) -> bool {
        self.is_grouped()
    }

    fn show_together(&mut self, tiled: &Tiled) {
        let root = tiled.pane_node(&|tab| self.tab(tab).map(|tab| tab.pane_id.clone()));
        if let Some(root) = root {
            TabsState::show_together(self, &root);
        }
    }

    fn open_beside(
        &mut self,
        host: &ListedHost,
        target: TmuxTarget,
        title: String,
        source: &str,
        direction: PaneDirection,
    ) -> String {
        let Some(profile) = profile_on(host, &target) else {
            return String::new();
        };
        self.open_pane(
            SessionSetEntry {
                profile,
                title,
                color: host.color().map(str::to_owned),
            },
            None,
            Some(SplitRequest {
                source: source.to_owned(),
                direction,
            }),
            None,
        )
    }
}

#[cfg(test)]
mod tests;
