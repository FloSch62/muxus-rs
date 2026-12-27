//! Terminals a server keeps, in the tab store (the tab store's half of
//! `client/src/rex-tabs.ts` and of `rexTabNews` in `rex-sessions.ts`).
//!
//! The rules that open tmux sessions (`features::tmux::plan`) are written over a
//! [`TmuxCanvas`]: here it is, on [`TabsState`]. A tab attached to a pane has a profile with
//! a kept target of kind `tmux`, which is all that says so: [`tmux_target`] reads it for a
//! host and [`tmux_source`] says where the tab's tmux is asked for something.
//!
//! A window of tmux becomes splits as `docs/parity/tmux.md` tells: with a strip on every
//! pane the plan splits the pane in focus to the right for a row and down for a column, the
//! first part stays where it was and the split takes the first part's share
//! ([`TmuxCanvas::split`]); with the one shared strip each pane is a tab and the tree is laid
//! out as it is ([`TmuxCanvas::show_together`]).
//!
//! [`kept_session_tabs`] finds the tabs of the session a tab shows, of Rex or tmux alike.
//! The rest is what a tab takes over from the server that keeps its terminal, Rex or tmux:
//! the terminal it attached to ([`kept_tab_attached`]), a new name of its session
//! ([`kept_session_news`]), a new reading of its host ([`follow_tmux_reading`]), the folder
//! of its program ([`follow_kept_cwd`]) and the size of its pane ([`pinned_size`]).

use muxus_core::environments::EnvironmentTarget;
use muxus_core::protocol::{KeptAttachment, LocalProfile, SessionProfile};
use muxus_core::tmux::TmuxSession;
use muxus_core::wsl::{wsl_launch, wsl_windows_path};
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::terminal::TmuxTarget;

use crate::features::tmux::pinned_size::{TerminalCells, pinned_size_noted};
use crate::features::tmux::plan::{self, Followed, TabShell, Tiled, TmuxCanvas, TmuxTab};
use crate::features::tmux::records::ListedHost;
use crate::state::tab_groups::{SplitRequest, kept_session, kept_target, target_key};
use crate::state::tab_state::{SessionSetEntry, TabPatch, TabsState, TerminalTab};
use crate::state::tab_titles::{automatic_title, automatic_title_patch};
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

/// Where the tmux that keeps a tab's pane is asked for something: on this computer or over
/// the tab's own connection (`tabKeptSource`). None while the tab has no connection, and
/// for a tab in a WSL distribution.
pub fn tmux_source(tab: &TerminalTab) -> Option<EnvironmentSource> {
    let wsl = wsl_distribution(tab);
    plan::tab_source(tab.profile.as_ref(), shell_of(&wsl), tab.conn_id.as_deref())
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

/// The tabs of this window attached to the session `tab` shows, itself included: what
/// opening the session with its layout put on screen (`rexSessionTabs`). They are of the
/// same server, session and host. None for a tab that shows no session a server keeps.
pub fn kept_session_tabs<'a>(tabs: &'a [TerminalTab], tab: &TerminalTab) -> Vec<&'a TerminalTab> {
    let named = |profile: &SessionProfile| {
        kept_session(Some(profile))
            .filter(|kept| kept.session.as_deref().is_some_and(|id| !id.is_empty()))
    };
    let Some((profile, kept)) = tab
        .profile
        .as_ref()
        .and_then(|profile| Some((profile, named(profile)?)))
    else {
        return Vec::new();
    };
    tabs.iter()
        .filter(|candidate| {
            candidate.profile.as_ref().is_some_and(|other| {
                other.kind() == profile.kind()
                    && named(other).is_some_and(|theirs| {
                        theirs.kind == kept.kind && theirs.session == kept.session
                    })
                    && target_key(other) == target_key(profile)
            })
        })
        .collect()
}

/// A tab has attached, and comes back to this very terminal from here on. One that started
/// its session takes the session's name, as the tabs opened from the list have it: it was
/// opened under the name of its host (`rexTabAttached`).
pub fn kept_tab_attached(tabs: &mut TabsState, tab_id: &str, attached: &KeptAttachment) {
    let Some(tab) = tabs.tab(tab_id) else {
        return;
    };
    let started = tab
        .profile
        .as_ref()
        .and_then(kept_target)
        .and_then(EnvironmentTarget::kept_terminal)
        .is_some_and(|kept| kept.start_new == Some(true));
    let this_computer =
        matches!(tab.profile, Some(SessionProfile::Local(_))) && wsl_distribution(tab).is_none();
    let patch = plan::attached_title(
        started,
        this_computer,
        attached.name.as_deref(),
        automatic_title(tab),
    )
    .map(|title| automatic_title_patch(tab, title));
    tabs.set_rex_terminal(
        tab_id,
        &attached.session,
        &attached.block,
        attached.name.as_deref(),
    );
    if let Some(patch) = patch {
        tabs.update(tab_id, patch);
    }
}

/// The server of the session a tab shows said that something about it changed
/// (`rexTabNews`). With a `name` the session was renamed, by a person or by a program in it:
/// the tab asks for it by that name from now on. `listed` says whether the sessions of the
/// tab's host are listed: there the next reading renames the tab, as it knows the session's
/// terminals, and whoever keeps the lists reads the host again right away (`readForNews`);
/// without, the name is all there is and a title Muxus gave the tab follows it at once.
/// Whether the tab changed.
pub fn kept_session_news(
    tabs: &mut TabsState,
    tab_id: &str,
    name: Option<&str>,
    listed: bool,
) -> bool {
    let Some(tab) = tabs.tab(tab_id) else {
        return false;
    };
    let kept = tab
        .profile
        .as_ref()
        .and_then(kept_target)
        .and_then(EnvironmentTarget::kept_terminal);
    let Some((kept, session, block)) =
        kept.and_then(|kept| Some((kept, kept.session.clone()?, kept.block.clone()?)))
    else {
        return false;
    };
    let Some(name) = name.filter(|name| !name.is_empty() && Some(*name) != kept.name.as_deref())
    else {
        return false;
    };
    let patch = (!listed)
        .then(|| plan::renamed_title(kept.name.as_deref(), name, automatic_title(tab)))
        .flatten()
        .map(|title| automatic_title_patch(tab, title));
    tabs.set_rex_terminal(tab_id, &session, &block, Some(name));
    if let Some(patch) = patch {
        tabs.update(tab_id, patch);
    }
    true
}

/// Keep the tabs of a host's tmux sessions in step with a new reading (`followRexReading`,
/// for tmux). A session renamed on the server is asked for by its new name from then on,
/// and a title Muxus gave a tab follows the session's name and the program in its pane. A
/// title the person typed is theirs and stays. Whether a tab changed.
pub fn follow_tmux_reading(
    tabs: &mut TabsState,
    host: &ListedHost,
    sessions: &[TmuxSession],
) -> bool {
    let followed: Vec<(String, TmuxTarget, Followed)> = tabs
        .tabs
        .iter()
        .filter_map(|tab| {
            let target = tmux_target(tab, host)?;
            let followed = plan::follow_reading(host, sessions, &target, automatic_title(tab));
            (followed != Followed::default()).then(|| (tab.id.clone(), target, followed))
        })
        .collect();
    for (id, target, followed) in &followed {
        if let (Some(name), Some(session), Some(block)) =
            (&followed.name, &target.session, &target.block)
        {
            tabs.set_rex_terminal(id, session, block, Some(name));
        }
        if let Some(title) = &followed.title
            && let Some(tab) = tabs.tab(id)
        {
            let patch = automatic_title_patch(tab, title.clone());
            tabs.update(id, patch);
        }
    }
    !followed.is_empty()
}

/// The folder a tab's program is in, as its shell reports it or the server that keeps its
/// terminal (`followCwd`). This computer's files are known by their Windows paths, those in
/// WSL too. Whether the tab changed.
pub fn follow_cwd(tabs: &mut TabsState, tab_id: &str, reported: &str) -> bool {
    let Some(tab) = tabs.tab(tab_id) else {
        return false;
    };
    let cwd = match &tab.wsl {
        Some(wsl) if reported.starts_with('/') => wsl_windows_path(reported, &wsl.distribution),
        _ => reported.to_owned(),
    };
    if tab.terminal_cwd.as_deref() == Some(cwd.as_str()) {
        return false;
    }
    tabs.update(
        tab_id,
        TabPatch {
            terminal_cwd: Some(Some(cwd)),
            ..TabPatch::default()
        },
    )
}

/// `terminal-cwd`: the folder the server that keeps a tab's terminal tells. A shell in a
/// tmux pane seldom reports its folder; tmux knows it all the same. Only a full path is one.
pub fn follow_kept_cwd(tabs: &mut TabsState, tab_id: &str, cwd: &str) -> bool {
    cwd.starts_with('/') && follow_cwd(tabs, tab_id, cwd)
}

/// A terminal drawn at the size its server gives it, where that is not the size of its
/// pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedSize {
    pub cells: TerminalCells,
    /// It differs enough from what fits the pane to say so.
    pub noted: bool,
}

/// `terminal-size`: what a terminal does with the size its pane has on the server, which
/// is what its program draws for (`applyServerSize`). `fits` is what would fit the pane
/// here. The same size is the terminal's own again; any other is kept until the pane fits
/// it, while the server goes on being told what would fit.
pub fn pinned_size(given: TerminalCells, fits: Option<TerminalCells>) -> Option<PinnedSize> {
    (fits != Some(given)).then(|| PinnedSize {
        cells: given,
        noted: pinned_size_noted(given, fits),
    })
}

#[cfg(test)]
mod tests;
