//! How tmux sessions open into the tabs and splits of a window (the tmux half of
//! `client/src/rex-tabs.ts` and of `openMade` / `splitRexTerminal` in `rex-sessions.ts`).
//!
//! The rules are written over a [`TmuxCanvas`]: what they need of a window's tabs. The
//! window implements it on its tab store, where a tab attached to a pane has a profile with
//! a kept target of kind `tmux` ([`TmuxTarget`] says which): [`tmux_profile`] makes that
//! profile, [`tmux_target_on`] reads it back for a host, and [`tab_source`] says where the
//! tab's tmux is asked for something.
//!
//! # How a tmux window becomes splits here
//!
//! tmux lays a window out as rows and columns of panes. `muxus_tmux::to_session_layout`
//! turns that into nested halves ([`SessionLayout`]): a row or column of several panes is
//! its first pane beside the rest, a row is `horizontal` (left and right) and a column
//! `vertical` (top and bottom), and the ratio is the first part's share of the cells.
//! [`open_window`] walks that tree: a `horizontal` split splits the pane to the right, a
//! `vertical` one down, the first part stays in the pane that was split and the second
//! goes into the new one, and the split is given the layout's ratio. The arrangement is
//! taken once; panes moved here or there afterwards stay where each side put them.

use std::collections::HashSet;

use muxus_core::protocol::{LocalProfile, SessionProfile};
use muxus_core::tmux::{
    LayoutDirection, SessionLayout, SplitSide, TmuxAction, TmuxMade, TmuxPane, TmuxSession,
    TmuxWindow,
};
use muxus_session::environments::EnvironmentSource;
use muxus_session::tmux::terminal::TmuxTarget;

use super::names::{tab_title, terminal_by_id};
use super::records::ListedHost;
use crate::state::workspace_layout::{PaneDirection, PaneNode, SplitDirection};

/// The profile of a tab attached to a pane that `host`'s tmux keeps
/// (`rexProfile(host, target, 'tmux')`): the host's own with the pane as its environment,
/// or a local one for this computer. A WSL distribution's profile is made where its shells
/// are (`wslProfile`), so there is none for one here.
pub fn tmux_profile(host: &ListedHost, target: &TmuxTarget) -> Option<SessionProfile> {
    if host.wsl().is_some() {
        return None;
    }
    let Some(profile) = host.rest.get("profile") else {
        return Some(SessionProfile::Local(LocalProfile {
            environment: Some(target.environment()),
            ..LocalProfile::default()
        }));
    };
    let mut profile = profile.as_object()?.clone();
    profile.insert(
        "environment".into(),
        serde_json::to_value(target.environment()).ok()?,
    );
    serde_json::from_value(profile.into()).ok()
}

/// Where the local shell of a tab runs, as the WSL code tells it (`wslLaunch` and
/// `tabWslDistribution`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TabShell<'a> {
    #[default]
    ThisComputer,
    /// In a WSL distribution, named once it is known.
    Wsl(Option<&'a str>),
}

/// The pane a tab is attached to on `host`, or none for any other tab (`rexTargetOn`, for
/// tmux).
pub fn tmux_target_on(
    profile: Option<&SessionProfile>,
    shell: TabShell<'_>,
    host: &ListedHost,
) -> Option<TmuxTarget> {
    let (target, ssh) = match profile? {
        SessionProfile::Local(local) => (TmuxTarget::of(local.environment.as_ref())?, None),
        SessionProfile::Ssh(ssh) => (TmuxTarget::of(ssh.environment.as_ref())?, Some(ssh)),
        _ => return None,
    };
    if let Some(distribution) = host.wsl() {
        let same = matches!(
            shell,
            TabShell::Wsl(Some(tab)) if ssh.is_none() && tab.to_lowercase() == distribution.to_lowercase()
        );
        return same.then_some(target);
    }
    let Some(of_host) = host.rest.get("profile") else {
        return (ssh.is_none() && shell == TabShell::ThisComputer).then_some(target);
    };
    let ssh = ssh?;
    let saved = of_host.get("profileId").and_then(|id| id.as_str());
    let same = match saved.filter(|id| !id.is_empty()) {
        Some(id) => ssh.profile_id.as_deref() == Some(id),
        None => {
            ssh.profile_id.is_none()
                && of_host.get("target").and_then(|target| target.as_str())
                    == Some(ssh.target.as_str())
        }
    };
    same.then_some(target)
}

/// Where the tmux that keeps a tab's pane is asked for something: on this computer or
/// over the tab's own connection (`tabKeptSource`). None while the tab has no connection,
/// and for a tab in a WSL distribution, whose source the WSL code names.
pub fn tab_source(
    profile: Option<&SessionProfile>,
    shell: TabShell<'_>,
    conn_id: Option<&str>,
) -> Option<EnvironmentSource> {
    match profile? {
        SessionProfile::Local(_) => {
            (shell == TabShell::ThisComputer).then_some(EnvironmentSource::Local)
        }
        _ => conn_id.map(EnvironmentSource::ssh),
    }
}

/// A tab of this window attached to a host's tmux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TmuxTab {
    pub id: String,
    /// The pane of the canvas the tab is in.
    pub pane: String,
    pub target: TmuxTarget,
}

/// Tabs laid out together in a shared strip: what [`TmuxCanvas::show_together`] is given.
#[derive(Clone, Debug, PartialEq)]
pub enum Tiled {
    Tab(String),
    Split {
        direction: SplitDirection,
        /// The first part's share, kept between a tenth and nine tenths.
        ratio: f64,
        first: Box<Tiled>,
        second: Box<Tiled>,
    },
}

impl Tiled {
    /// The canvas the tree stands for, each tab in the pane it is in (the `PaneNode` that
    /// `openRexWindow` hands `showTogether`). Nothing for a tab without a pane.
    pub fn pane_node(&self, pane_of: &dyn Fn(&str) -> Option<String>) -> Option<PaneNode> {
        match self {
            Tiled::Tab(tab) => Some(PaneNode::pane(pane_of(tab)?, Some(tab))),
            Tiled::Split {
                direction,
                ratio,
                first,
                second,
            } => match (first.pane_node(pane_of), second.pane_node(pane_of)) {
                (Some(a), Some(b)) => {
                    let id = format!("kept-{}", a.id());
                    Some(PaneNode::split(id, *direction, *ratio, a, b))
                }
                (a, b) => a.or(b),
            },
        }
    }
}

/// What the rules need of a window's tabs (`useTabsStore`).
pub trait TmuxCanvas {
    /// The tabs attached to `host`'s tmux, in tab order (`rexTabs` for tmux): those whose
    /// profile is the host's and whose target is of kind `tmux`.
    fn tmux_tabs(&self, host: &ListedHost) -> Vec<TmuxTab>;
    /// Open a tab attached to `target` in the focused pane, in the host's color, and show
    /// it (`open(rexProfile(host, target, 'tmux'), title)`). Returns the tab's id.
    fn open(&mut self, host: &ListedHost, target: TmuxTarget, title: String) -> String;
    fn activate(&mut self, tab: &str);
    fn active_tab(&self) -> Option<String>;
    fn active_pane(&self) -> String;
    fn focus_pane(&mut self, pane: &str);
    fn pane_of(&self, tab: &str) -> Option<String>;
    /// Split a pane; with a `ratio` the new split is given it (`split`, then `resizeSplit`
    /// of the new pane's parent). Returns the new pane.
    fn split(&mut self, pane: &str, direction: PaneDirection, ratio: Option<f64>)
    -> Option<String>;
    /// Whether the window has one strip of tabs for all of its panes (`groups`).
    fn shared_strip(&self) -> bool {
        false
    }
    /// In a shared strip: lay these tabs out together (`showTogether`).
    fn show_together(&mut self, _tiled: &Tiled) {}
    /// In a shared strip: open a tab in a pane of its own on that side of `source`
    /// (`openPane`). Without one it opens in the focused pane.
    fn open_beside(
        &mut self,
        host: &ListedHost,
        target: TmuxTarget,
        title: String,
        _source: &str,
        _direction: PaneDirection,
    ) -> String {
        self.open(host, target, title)
    }
}

fn session_tabs(canvas: &dyn TmuxCanvas, host: &ListedHost, session: &str) -> Vec<TmuxTab> {
    canvas
        .tmux_tabs(host)
        .into_iter()
        .filter(|tab| tab.target.session.as_deref() == Some(session))
        .collect()
}

/// The open tab already attached to a pane, if there is one in this window (`attachedTab`).
pub fn attached_tab(
    canvas: &dyn TmuxCanvas,
    host: &ListedHost,
    session: &str,
    pane: &str,
) -> Option<String> {
    session_tabs(canvas, host, session)
        .into_iter()
        .find(|tab| tab.target.block.as_deref() == Some(pane))
        .map(|tab| tab.id)
}

/// The tabs of this window whose panes were ended on purpose just now: all of a session's,
/// or those of the panes named. Left open they would only say that their pane is gone, and
/// offer to start it again (`closeEndedRexTabs`; the window closes them, asking about
/// unsaved files first).
pub fn ended_tabs(
    canvas: &dyn TmuxCanvas,
    host: &ListedHost,
    session: &str,
    panes: Option<&[String]>,
) -> Vec<String> {
    session_tabs(canvas, host, session)
        .into_iter()
        .filter(|tab| match panes {
            None => true,
            Some(panes) => tab
                .target
                .block
                .as_ref()
                .is_some_and(|block| panes.contains(block)),
        })
        .map(|tab| tab.id)
        .collect()
}

fn target_of(session: &TmuxSession, pane: Option<&TmuxPane>) -> TmuxTarget {
    TmuxTarget {
        session: Some(session.id.clone()),
        name: Some(session.label.clone()),
        block: pane.map(|pane| pane.id.clone()),
        start_new: false,
    }
}

fn open_tab(
    canvas: &mut dyn TmuxCanvas,
    host: &ListedHost,
    session: &TmuxSession,
    pane: &TmuxPane,
) -> String {
    let title = format!("{}{}", tab_title(session, pane), host.suffix());
    canvas.open(host, target_of(session, Some(pane)), title)
}

/// Attach to one pane in a tab, or bring the tab that already shows it to the front
/// (`openRexTerminal`).
pub fn open_terminal(
    canvas: &mut dyn TmuxCanvas,
    host: &ListedHost,
    session: &TmuxSession,
    pane: &TmuxPane,
) -> String {
    if let Some(existing) = attached_tab(canvas, host, &session.id, &pane.id) {
        canvas.activate(&existing);
        return existing;
    }
    open_tab(canvas, host, session, pane)
}

fn pane_direction(direction: LayoutDirection) -> PaneDirection {
    match direction {
        LayoutDirection::Horizontal => PaneDirection::Right,
        LayoutDirection::Vertical => PaneDirection::Down,
    }
}

fn split_direction(direction: LayoutDirection) -> SplitDirection {
    match direction {
        LayoutDirection::Horizontal => SplitDirection::Horizontal,
        LayoutDirection::Vertical => SplitDirection::Vertical,
    }
}

/// Open a window of a session the way tmux arranges it: each pane in a pane of its own,
/// split and sized as on the server (`openRexWindow`).
pub fn open_window(
    canvas: &mut dyn TmuxCanvas,
    host: &ListedHost,
    session: &TmuxSession,
    window: &TmuxWindow,
) -> Vec<String> {
    if canvas.shared_strip() {
        let ids: Vec<(String, String)> = window
            .terminals
            .iter()
            .map(|pane| (pane.id.clone(), open_terminal(canvas, host, session, pane)))
            .collect();
        fn tree(layout: &SessionLayout, ids: &[(String, String)]) -> Option<Tiled> {
            match layout {
                SessionLayout::Terminal { terminal } => ids
                    .iter()
                    .find(|(pane, _)| pane == terminal)
                    .map(|(_, tab)| Tiled::Tab(tab.clone())),
                SessionLayout::Split {
                    direction,
                    ratio,
                    first,
                    second,
                } => match (tree(first, ids), tree(second, ids)) {
                    (Some(a), Some(b)) => Some(Tiled::Split {
                        direction: split_direction(*direction),
                        ratio: ratio.clamp(0.1, 0.9),
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (a, b) => a.or(b),
                },
            }
        }
        if let Some(root) = window.layout.as_ref().and_then(|layout| tree(layout, &ids)) {
            canvas.show_together(&root);
        }
        let opened: Vec<String> = ids.into_iter().map(|(_, tab)| tab).collect();
        if let Some(first) = opened.first() {
            canvas.activate(first);
        }
        return opened;
    }
    struct Placing<'a> {
        host: &'a ListedHost,
        session: &'a TmuxSession,
        window: &'a TmuxWindow,
        opened: Vec<String>,
    }
    fn place(
        canvas: &mut dyn TmuxCanvas,
        placing: &mut Placing<'_>,
        layout: &SessionLayout,
        pane_id: &str,
    ) {
        match layout {
            SessionLayout::Terminal { terminal } => {
                let found = placing
                    .window
                    .terminals
                    .iter()
                    .find(|pane| pane.id == *terminal);
                let Some(pane) = found else {
                    return;
                };
                canvas.focus_pane(pane_id);
                placing
                    .opened
                    .push(open_tab(canvas, placing.host, placing.session, pane));
            }
            SessionLayout::Split {
                direction,
                ratio,
                first,
                second,
            } => {
                let added = canvas.split(pane_id, pane_direction(*direction), Some(*ratio));
                let Some(added) = added else {
                    return;
                };
                place(canvas, placing, first, pane_id);
                place(canvas, placing, second, &added);
            }
        }
    }
    let mut placing = Placing {
        host,
        session,
        window,
        opened: Vec::new(),
    };
    let tiled: HashSet<&str> = window
        .layout
        .as_ref()
        .map(|layout| layout.terminals().into_iter().collect())
        .unwrap_or_default();
    if let Some(layout) = &window.layout
        && !tiled.is_empty()
    {
        let start = canvas.active_pane();
        place(canvas, &mut placing, layout, &start);
    }
    // Panes outside the tiled layout open as tabs beside the rest.
    for pane in &window.terminals {
        if !tiled.contains(pane.id.as_str()) {
            placing.opened.push(open_tab(canvas, host, session, pane));
        }
    }
    if let Some(first) = placing.opened.first() {
        canvas.activate(first);
    }
    placing.opened
}

/// Open a session: every pane of it. tmux has one window in front, but only its own
/// clients move it there: the tabs here show every window at once and leave it be. So the
/// window in front opens with its arrangement when it is split, and where it is a single
/// pane, the first window that is split is laid out instead, so a split made here is there
/// again. The panes of the other windows open as tabs behind it, in tmux's order. A
/// session that has all of its panes in tabs here comes to the front instead; one that has
/// some of them gets the rest (`openRexSession`).
pub fn open_session(canvas: &mut dyn TmuxCanvas, host: &ListedHost, session: &TmuxSession) {
    let open = session_tabs(canvas, host, &session.id);
    if let Some(first) = open.first() {
        let missing: Vec<&TmuxPane> = session
            .terminals()
            .filter(|pane| {
                !open
                    .iter()
                    .any(|tab| tab.target.block.as_deref() == Some(pane.id.as_str()))
            })
            .collect();
        if missing.is_empty() {
            let active = canvas.active_tab();
            if !open.iter().any(|tab| Some(&tab.id) == active.as_ref()) {
                canvas.activate(&first.id);
            }
            return;
        }
        // Some of it is on screen: the rest joins those tabs, and the first of the rest
        // comes to the front.
        let added: Vec<String> = missing
            .into_iter()
            .map(|pane| {
                canvas.focus_pane(&first.pane);
                open_tab(canvas, host, session, pane)
            })
            .collect();
        canvas.activate(&added[0]);
        return;
    }
    if session.terminals().next().is_none() {
        // An empty session gets its first pane on attach.
        let title = format!("{}{}", session.label, host.suffix());
        canvas.open(host, target_of(session, None), title);
        return;
    }
    let windows: Vec<&TmuxWindow> = session
        .windows
        .iter()
        .filter(|window| !window.terminals.is_empty())
        .collect();
    let active = windows
        .iter()
        .find(|window| Some(&window.id) == session.active_window.as_ref())
        .unwrap_or(&windows[0]);
    let divided = |window: &TmuxWindow| window.terminals.len() > 1;
    let shown = if divided(active) {
        active
    } else {
        windows
            .iter()
            .find(|window| divided(window))
            .unwrap_or(active)
    };
    let mut home: Option<String> = None;
    let mut front: Option<String> = None;
    for window in &windows {
        // In a shared strip every split window gets its own layout. Independent strips
        // have a single canvas, for the window that is shown.
        let tiled = (window.id == shown.id || canvas.shared_strip()) && divided(window);
        if let Some(home) = &home {
            canvas.focus_pane(home);
        }
        let opened = if tiled {
            open_window(canvas, host, session, window)
        } else {
            window
                .terminals
                .iter()
                .map(|pane| {
                    if let Some(home) = &home {
                        canvas.focus_pane(home);
                    }
                    open_tab(canvas, host, session, pane)
                })
                .collect()
        };
        if home.is_none() {
            home = opened.first().and_then(|tab| canvas.pane_of(tab));
        }
        if window.id == shown.id {
            front = opened.first().cloned();
        }
    }
    if let Some(front) = front {
        canvas.activate(&front);
    }
}

/// Connect to a host straight into tmux: its first session, started together with the
/// server when the host has none (`connectInRex` for tmux).
pub fn connect_in_tmux(canvas: &mut dyn TmuxCanvas, host: &ListedHost) -> String {
    canvas.open(
        host,
        TmuxTarget::default(),
        format!("tmux{}", host.suffix()),
    )
}

/// What a new terminal asks tmux for: a session of its own, started for the tab and named
/// by tmux (`newKeptSession`).
pub fn new_session_target() -> TmuxTarget {
    TmuxTarget {
        start_new: true,
        ..TmuxTarget::default()
    }
}

/// What splitting or duplicating a tab attached to a pane asks of tmux: a second view of
/// the same pane would only mirror the first. With a side the pane is split in tmux the
/// way its pane is split here, so tmux keeps the arrangement; without one the new pane
/// gets a window of its own (`rexSiblingProfile`). Nothing for a tab that is not attached
/// to a pane tmux has named.
pub fn sibling_action(target: &TmuxTarget, side: Option<SplitSide>) -> Option<TmuxAction> {
    let session = target.session.clone()?;
    let block = target.block.clone()?;
    Some(match side {
        Some(direction) => TmuxAction::Split {
            session,
            block,
            direction,
        },
        None => TmuxAction::NewWindow { session },
    })
}

/// The target of the tab that shows what [`sibling_action`] made.
pub fn sibling_target(target: &TmuxTarget, made: &TmuxMade) -> TmuxTarget {
    TmuxTarget {
        session: Some(made.session.clone()),
        block: made.block.clone(),
        name: target.name.clone(),
        start_new: false,
    }
}

/// Open the pane an action made (`openMade`). `split` names the tab it was split from and
/// the side, which a shared strip opens it on.
pub fn open_made(
    canvas: &mut dyn TmuxCanvas,
    host: &ListedHost,
    made: &TmuxMade,
    session: Option<&TmuxSession>,
    split: Option<(&str, PaneDirection)>,
) -> String {
    let name = made
        .name
        .clone()
        .or_else(|| session.map(|session| session.label.clone()))
        .unwrap_or_else(|| "tmux".into());
    let target = TmuxTarget {
        session: Some(made.session.clone()),
        block: made.block.clone(),
        name: Some(name.clone()),
        start_new: false,
    };
    let title = format!("{name}{}", host.suffix());
    match split {
        Some((source, direction)) if canvas.shared_strip() => {
            canvas.open_beside(host, target, title, source, direction)
        }
        _ => canvas.open(host, target, title),
    }
}

/// Open a pane that was split off another from the list: in a pane on the same side of the
/// tab that shows the one it was split from (`splitRexTerminal`, once tmux has answered).
pub fn open_split(
    canvas: &mut dyn TmuxCanvas,
    host: &ListedHost,
    session: &TmuxSession,
    from: &str,
    direction: PaneDirection,
    made: &TmuxMade,
) -> String {
    let beside = attached_tab(canvas, host, &session.id, from);
    if let Some(pane) = beside.as_deref().and_then(|tab| canvas.pane_of(tab))
        && let Some(added) = canvas.split(&pane, direction, None)
    {
        canvas.focus_pane(&added);
    }
    let split = beside.as_deref().map(|tab| (tab, direction));
    open_made(canvas, host, made, Some(session), split)
}

/// The title a tab takes once it has attached, when it started its session: the session's
/// name, as the tabs opened from the list have it. It was opened under the name of its
/// host (`rexTabAttached`). `automatic` is the title Muxus gave the tab.
pub fn attached_title(
    started: bool,
    this_computer: bool,
    name: Option<&str>,
    automatic: &str,
) -> Option<String> {
    let name = name.filter(|name| started && !name.is_empty())?;
    Some(if this_computer {
        name.to_string()
    } else {
        format!("{name} · {automatic}")
    })
}

/// The title of a tab whose session was renamed, on a host whose sessions are not listed:
/// the name is all there is to follow (`rexTabNews`). Nothing for a title that does not
/// start with the old name, which the person typed.
pub fn renamed_title(was: Option<&str>, name: &str, title: &str) -> Option<String> {
    let was = was.filter(|was| !was.is_empty())?;
    let rest = title.strip_prefix(was)?;
    (rest.is_empty() || rest.starts_with(" · ")).then(|| format!("{name}{rest}"))
}

/// What a tab takes over from a new reading of its host (`followRexReading`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Followed {
    /// The session was renamed on the server: the tab asks for it by this name from now on.
    pub name: Option<String>,
    /// The title Muxus gives the tab now. A title the person typed is theirs and stays.
    pub title: Option<String>,
}

/// Keep a tab in step with a new reading: the session's name, and the title that follows
/// it and the program in its pane.
pub fn follow_reading(
    host: &ListedHost,
    sessions: &[TmuxSession],
    target: &TmuxTarget,
    automatic: &str,
) -> Followed {
    let mut followed = Followed::default();
    let (Some(id), Some(block)) = (&target.session, &target.block) else {
        return followed;
    };
    let Some(session) = sessions.iter().find(|session| session.id == *id) else {
        return followed;
    };
    if Some(&session.label) != target.name.as_ref() {
        followed.name = Some(session.label.clone());
    }
    if let Some(pane) = terminal_by_id(session, block) {
        let title = format!("{}{}", tab_title(session, pane), host.suffix());
        if title != automatic {
            followed.title = Some(title);
        }
    }
    followed
}
