//! What a window knows of git (`client/src/components/source-control-status.ts` and
//! `source-control-actions.ts`): one hub per window. It follows the session in front, reads
//! the repositories of that session's folders while a view shows them, counts their changes
//! for the rail while none does, runs the actions of the views and keeps what they are doing,
//! so every view of the window shows the same.
//!
//! The window tells the hub what it shows with [`SourceControlHub::sync`] and
//! [`SourceControlHub::set_catalog`], reads [`SourceControlHub::count`] for its rail, and
//! does what [`SourceControlEvent`] asks.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use muxus_core::source_control::{
    SourceControlAction, SourceControlCommitResponse, SourceControlStatusResponse,
    SourceControlTarget,
};
use muxus_session::Backend;
use muxus_store::prefs::state::SourceControlHostChoice;
use muxus_ui::gpui_kit::{App, Context, EntityId, EventEmitter, Global, Task};
use muxus_ui::theme::Status;

use super::activity::{ActionFailure, Activity, repository_key};
use super::hosts::{source_control_host_for, source_control_patch, with_host, without_host};
use super::model::{
    DiffRequest, DiffTab, ScopeTab, SourceControlHostRecord, SourceControlScope, action_failure,
    action_progress, action_success, diff_tab_path, followed_session_id, repository_file_path,
    scope_enabled, session_scope, source_control_count,
};
use crate::features::launcher::kit::{show_error_toast, show_toast};
use crate::model::{HostMetadata, SavedHostProfile, SshHostEntry};

/// A reading this old is read again when a view comes to show it (`staleTime`).
const STALE_AFTER: Duration = Duration::from_secs(2);
/// A reading nobody shows is forgotten after this long.
const FORGET_AFTER: Duration = Duration::from_secs(300);
/// Sections that start folded, by the last part of their key. Commits and stashes are a look
/// back, not the work at hand.
const FOLDED_BY_DEFAULT: [&str; 3] = ["commits", "stashes", "entry"];

/// What the hub reads of its window.
#[derive(Clone, Debug, PartialEq)]
pub struct HubInput {
    pub tabs: Vec<ScopeTab>,
    /// The tab in front of the focused pane.
    pub active_tab: Option<String>,
    /// Settings → Source control (`sourceControlEnabled`): the rail has the view.
    pub enabled: bool,
    /// Read git on SSH hosts too (`sourceControlRemote`).
    pub remote: bool,
    /// Look again this often; 0 only when a view asks (`sourceControlRefreshSeconds`).
    pub refresh_seconds: f64,
    /// Addresses typed that were turned off in the view (`sourceControlOffHosts`).
    pub off_hosts: Vec<SourceControlHostChoice>,
    /// This computer runs Windows.
    pub windows: bool,
    /// The window has the keyboard: git is not read in the background.
    pub focused: bool,
}

impl Default for HubInput {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: None,
            enabled: true,
            remote: true,
            refresh_seconds: 10.,
            off_hosts: Vec::new(),
            windows: cfg!(windows),
            focused: true,
        }
    }
}

/// Preferences a view asks the window to write; `None` leaves one as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrefsChange {
    /// `sourceControlOffHosts`.
    pub off_hosts: Option<Vec<SourceControlHostChoice>>,
    /// `sourceControlRemote`.
    pub remote: Option<bool>,
}

/// What the hub asks its window to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceControlEvent {
    /// Open an editor tab beside the session's files and bring the session to the front
    /// (`openEditor` then `activate`). `path` is a file, or a comparison named by
    /// [`super::model::diff_tab_path`]; `preview`: the next one opened takes over the tab.
    OpenEditor {
        tab_id: String,
        path: String,
        preview: bool,
    },
    /// Write these preferences.
    Prefs(PrefsChange),
    /// A sidebar host's own choice was written: read the hosts again.
    HostsChanged,
}

/// Which session a view shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelTab {
    /// The session the window follows: the sidebar's view.
    Followed,
    /// One tab, by id: a tool pane.
    Tab(String),
}

/// A session as a view reads it (`useSourceControlScope`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScopeView {
    pub scope: Option<SourceControlScope>,
    /// Git runs for the scope.
    pub enabled: bool,
    /// There is something to ask git about, and the host's own choice is known.
    pub readable: bool,
}

/// What names one reading: the host and the folders asked about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StatusKey {
    pub scope_key: String,
    pub folders: Vec<String>,
}

impl StatusKey {
    pub fn of(scope: &SourceControlScope) -> Self {
        Self {
            scope_key: scope.key.clone(),
            folders: scope.folders.clone(),
        }
    }
}

/// The repositories of a host's folders as last read.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    pub data: Option<SourceControlStatusResponse>,
    /// Why the last reading failed.
    pub error: Option<String>,
    fetch: Option<u64>,
    updated: Option<Instant>,
    stale: bool,
}

impl Reading {
    pub fn fetching(&self) -> bool {
        self.fetch.is_some()
    }

    /// Nothing was read yet and a reading is under way (`isPending` while fetching).
    pub fn loading(&self) -> bool {
        self.data.is_none() && self.error.is_none() && self.fetching()
    }

    fn fresh(&self) -> bool {
        self.data.is_some()
            && !self.stale
            && self
                .updated
                .is_some_and(|updated| updated.elapsed() < STALE_AFTER)
    }
}

/// The count of a changes-only reading; `Some(None)` for a host without git or a shell.
#[derive(Clone, Debug, Default)]
struct CountReading {
    count: Option<Option<usize>>,
    fetch: Option<u64>,
    updated: Option<Instant>,
}

/// What a commit changed, read once when it is first opened.
#[derive(Clone, Debug, Default)]
pub struct CommitReading {
    pub data: Option<SourceControlCommitResponse>,
    pub error: Option<String>,
    pub pending: bool,
}

/// A sidebar host as the backend wrote it.
enum HostWritten {
    Ssh(String, Box<HostMetadata>),
    Profile(Box<SavedHostProfile>),
}

struct Viewer {
    tab: PanelTab,
    shown: bool,
    /// The scope it shows now, while that can be read.
    watch: Option<SourceControlScope>,
}

/// Comparisons of the index or the working tree show something else after an action: every
/// open one reads its sides again when its repository's number here changes.
#[derive(Default)]
pub struct FileGenerations(HashMap<(SourceControlTarget, String), u64>);

impl Global for FileGenerations {}

impl FileGenerations {
    pub fn of(target: &SourceControlTarget, root: &str, cx: &App) -> u64 {
        cx.try_global::<Self>()
            .and_then(|generations| generations.0.get(&(target.clone(), root.to_owned())))
            .copied()
            .unwrap_or(0)
    }

    pub fn bump(target: &SourceControlTarget, root: &str, cx: &mut App) {
        *cx.default_global::<Self>()
            .0
            .entry((target.clone(), root.to_owned()))
            .or_default() += 1;
    }
}

pub struct SourceControlHub {
    backend: Backend,
    input: HubInput,
    ssh_hosts: Vec<SshHostEntry>,
    saved_profiles: Vec<SavedHostProfile>,
    catalog_loaded: bool,
    /// The session the rail and the sidebar's view follow.
    followed: Option<String>,
    followed_view: ScopeView,
    readings: HashMap<StatusKey, Reading>,
    counts: HashMap<StatusKey, CountReading>,
    /// The reading the rail's count is kept up to date from, while no view shows the session.
    count_watch: Option<StatusKey>,
    viewers: HashMap<EntityId, Viewer>,
    commits: HashMap<(String, String, String), CommitReading>,
    activity: Activity,
    /// Folds the person changed, kept while the window is open so the view is as it was left.
    toggled: HashSet<String>,
    next_fetch: u64,
    refresh: Option<Task<()>>,
    /// Nothing is read: a scene or a test shows what it was given.
    frozen: bool,
}

impl EventEmitter<SourceControlEvent> for SourceControlHub {}

impl SourceControlHub {
    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            input: HubInput {
                // Nothing is read until the window says what it shows.
                enabled: false,
                ..HubInput::default()
            },
            ssh_hosts: Vec::new(),
            saved_profiles: Vec::new(),
            catalog_loaded: false,
            followed: None,
            followed_view: ScopeView::default(),
            readings: HashMap::new(),
            counts: HashMap::new(),
            count_watch: None,
            viewers: HashMap::new(),
            commits: HashMap::new(),
            activity: Activity::default(),
            toggled: HashSet::new(),
            next_fetch: 0,
            refresh: None,
            frozen: false,
        }
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn input(&self) -> &HubInput {
        &self.input
    }

    /// The window's tabs, focus or preferences changed. Cheap when nothing did; called on
    /// every frame of the window.
    pub fn sync(&mut self, input: HubInput, cx: &mut Context<Self>) {
        if input == self.input {
            return;
        }
        let previous = std::mem::replace(&mut self.input, input);
        if previous.refresh_seconds != self.input.refresh_seconds || self.refresh.is_none() {
            self.restart_refresh(cx);
        }
        // Coming back to the window is when a commit made elsewhere shows up.
        self.reconcile(!previous.focused && self.input.focused, cx);
        cx.notify();
    }

    /// The sidebar's hosts, once they are read and whenever they change: a host's own choice
    /// is known from them, and nothing is asked of an SSH host before.
    pub fn set_catalog(
        &mut self,
        ssh_hosts: Vec<SshHostEntry>,
        saved_profiles: Vec<SavedHostProfile>,
        cx: &mut Context<Self>,
    ) {
        if self.catalog_loaded
            && self.ssh_hosts == ssh_hosts
            && self.saved_profiles == saved_profiles
        {
            return;
        }
        self.ssh_hosts = ssh_hosts;
        self.saved_profiles = saved_profiles;
        self.catalog_loaded = true;
        self.reconcile(false, cx);
        cx.notify();
    }

    /// The session the window follows (`useSourceControlTabId`).
    pub fn followed(&self) -> Option<&str> {
        self.followed.as_deref()
    }

    /// The session a view shows, by the tab it was made for.
    pub fn tab_of(&self, tab: &PanelTab) -> Option<String> {
        match tab {
            PanelTab::Followed => self.followed.clone(),
            PanelTab::Tab(id) => Some(id.clone()),
        }
    }

    /// One session as a view reads it (`useSourceControlScope`).
    pub fn scope_view(&self, tab_id: Option<&str>) -> ScopeView {
        let tab = tab_id.and_then(|id| self.input.tabs.iter().find(|tab| tab.id == id));
        let scope = tab.and_then(|tab| {
            session_scope(tab, self.input.windows, |profile| {
                source_control_host_for(profile, &self.ssh_hosts, &self.saved_profiles)
            })
        });
        let Some(scope) = scope else {
            return ScopeView::default();
        };
        let off_keys: HashSet<String> = self
            .input
            .off_hosts
            .iter()
            .map(|host| host.key.clone())
            .collect();
        let enabled = scope_enabled(
            scope.local,
            scope.host.as_ref(),
            self.input.remote,
            &off_keys,
        );
        // Wait for the host's own choice before sending even a status check over SSH.
        let readable = enabled && !scope.folders.is_empty() && (scope.local || self.catalog_loaded);
        ScopeView {
            scope: Some(scope),
            enabled,
            readable,
        }
    }

    /// How many files are changed in the followed session's repositories, for the rail. The
    /// most recent reading wins, including a full status returned by a stage or commit
    /// (`useSourceControlCount`).
    pub fn count(&self) -> usize {
        let view = &self.followed_view;
        let (true, Some(scope)) = (view.readable, &view.scope) else {
            return 0;
        };
        let key = StatusKey::of(scope);
        let full = self
            .readings
            .get(&key)
            .and_then(|reading| Some((reading.updated?, reading.data.as_ref()?)));
        let changes = self
            .counts
            .get(&key)
            .and_then(|reading| Some((reading.updated?, reading.count?)));
        match (full, changes) {
            (Some((read, _)), Some((counted, count))) if counted > read => count.unwrap_or(0),
            (Some((_, status)), _) => source_control_count(status),
            (None, Some((_, count))) => count.unwrap_or(0),
            (None, None) => 0,
        }
    }

    // --- views ---------------------------------------------------------------------------

    /// A view says which session it shows and whether it is on screen; it is read while it
    /// is.
    pub fn set_viewer(&mut self, id: EntityId, tab: PanelTab, shown: bool, cx: &mut Context<Self>) {
        match self.viewers.get_mut(&id) {
            Some(viewer) if viewer.tab == tab && viewer.shown == shown => return,
            Some(viewer) => {
                viewer.tab = tab;
                viewer.shown = shown;
            }
            None => {
                self.viewers.insert(
                    id,
                    Viewer {
                        tab,
                        shown,
                        watch: None,
                    },
                );
            }
        }
        self.reconcile(false, cx);
        cx.notify();
    }

    pub fn remove_viewer(&mut self, id: EntityId, cx: &mut Context<Self>) {
        if self.viewers.remove(&id).is_some() {
            self.reconcile(false, cx);
            cx.notify();
        }
    }

    /// What was last read for a scope.
    pub fn reading(&self, scope: &SourceControlScope) -> Option<&Reading> {
        self.readings.get(&StatusKey::of(scope))
    }

    /// What was last read under a key: a view keeps the list of the folder before on screen
    /// until the new one is read.
    pub fn reading_of(&self, key: &StatusKey) -> Option<&Reading> {
        self.readings.get(key)
    }

    /// Read a scope's repositories again (`refetch`).
    pub fn refresh(&mut self, scope: &SourceControlScope, cx: &mut Context<Self>) {
        self.read(scope, cx);
    }

    fn fetch_id(&mut self) -> u64 {
        self.next_fetch += 1;
        self.next_fetch
    }

    fn read(&mut self, scope: &SourceControlScope, cx: &mut Context<Self>) {
        if self.frozen {
            return;
        }
        let key = StatusKey::of(scope);
        if self.readings.get(&key).is_some_and(Reading::fetching) {
            return;
        }
        let id = self.fetch_id();
        let reading = self.readings.entry(key.clone()).or_default();
        reading.fetch = Some(id);
        if reading.data.is_none() {
            reading.error = None;
        }
        cx.notify();
        let backend = self.backend.clone();
        let (target, folders) = (scope.target.clone(), scope.folders.clone());
        cx.spawn(async move |this, cx| {
            let result = backend.source_control_status(target, folders, false).await;
            let _ = this.update(cx, |this, cx| {
                // A reading that set out before an action would land after it with the old
                // state: the action took its number away.
                let Some(reading) = this
                    .readings
                    .get_mut(&key)
                    .filter(|reading| reading.fetch == Some(id))
                else {
                    return;
                };
                reading.fetch = None;
                match result {
                    Ok(status) => {
                        reading.data = Some(status);
                        reading.error = None;
                        reading.updated = Some(Instant::now());
                        reading.stale = false;
                    }
                    Err(error) => reading.error = Some(error.message),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read unless what is there was read just now.
    fn ensure_fresh(&mut self, scope: &SourceControlScope, cx: &mut Context<Self>) {
        if !self
            .readings
            .get(&StatusKey::of(scope))
            .is_some_and(Reading::fresh)
        {
            self.read(scope, cx);
        }
    }

    /// Keep only the count as the terminal moves through folders.
    fn read_count(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.followed_view.scope.clone() else {
            return;
        };
        if self.frozen {
            return;
        }
        let key = StatusKey::of(&scope);
        if self.counts.get(&key).is_some_and(|c| c.fetch.is_some()) {
            return;
        }
        let id = self.fetch_id();
        self.counts.entry(key.clone()).or_default().fetch = Some(id);
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend
                .source_control_status(scope.target, scope.folders, true)
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(reading) = this
                    .counts
                    .get_mut(&key)
                    .filter(|reading| reading.fetch == Some(id))
                else {
                    return;
                };
                reading.fetch = None;
                if let Ok(status) = result {
                    reading.count = Some(match &status {
                        SourceControlStatusResponse::Ok { .. } => {
                            Some(source_control_count(&status))
                        }
                        _ => None,
                    });
                    reading.updated = Some(Instant::now());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Bring what is followed, watched and counted in line with the window.
    fn reconcile(&mut self, focus_returned: bool, cx: &mut Context<Self>) {
        self.followed = if self.input.enabled {
            followed_session_id(
                &self.input.tabs,
                self.input.active_tab.as_deref(),
                self.followed.as_deref(),
            )
        } else {
            None
        };
        self.followed_view = self.scope_view(self.followed.as_deref());

        let ids: Vec<EntityId> = self.viewers.keys().copied().collect();
        let mut panel_shown = false;
        for id in ids {
            let (tab, shown, before) = {
                let viewer = &self.viewers[&id];
                (
                    viewer.tab.clone(),
                    viewer.shown,
                    viewer.watch.as_ref().map(StatusKey::of),
                )
            };
            let tab_id = self.tab_of(&tab);
            panel_shown |= shown && tab_id.is_some() && tab_id == self.followed;
            let view = self.scope_view(tab_id.as_deref());
            let watch = view.scope.filter(|_| shown && view.readable);
            if let Some(scope) = &watch {
                if focus_returned {
                    self.read(scope, cx);
                } else if before != Some(StatusKey::of(scope)) {
                    self.ensure_fresh(scope, cx);
                }
            }
            if let Some(viewer) = self.viewers.get_mut(&id) {
                viewer.watch = watch;
            }
        }

        let wanted = self
            .followed_view
            .scope
            .as_ref()
            .filter(|_| {
                self.followed_view.readable
                    && self.input.focused
                    && !panel_shown
                    && self.input.refresh_seconds > 0.
            })
            .map(StatusKey::of);
        if wanted != self.count_watch {
            self.count_watch = wanted;
            let stale = self.count_watch.as_ref().is_some_and(|key| {
                !self.counts.get(key).is_some_and(|reading| {
                    reading
                        .updated
                        .is_some_and(|updated| updated.elapsed() < STALE_AFTER)
                })
            });
            if stale {
                self.read_count(cx);
            }
        }
        self.forget_old_readings();
    }

    fn forget_old_readings(&mut self) {
        let watched: HashSet<StatusKey> = self
            .viewers
            .values()
            .filter_map(|viewer| viewer.watch.as_ref().map(StatusKey::of))
            .chain(self.count_watch.clone())
            .chain(self.followed_view.scope.as_ref().map(StatusKey::of))
            .collect();
        let old = |updated: Option<Instant>| {
            updated.is_none_or(|updated| updated.elapsed() > FORGET_AFTER)
        };
        self.readings.retain(|key, reading| {
            watched.contains(key) || reading.fetching() || !old(reading.updated)
        });
        self.counts.retain(|key, reading| {
            watched.contains(key) || reading.fetch.is_some() || !old(reading.updated)
        });
    }

    fn restart_refresh(&mut self, cx: &mut Context<Self>) {
        let seconds = self.input.refresh_seconds;
        if seconds.is_nan() || seconds <= 0. {
            self.refresh = None;
            return;
        }
        self.refresh = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs_f64(seconds))
                    .await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    return;
                }
            }
        }));
    }

    /// The refresh interval came round: what is on screen is read again, and the rail's
    /// count where no view shows the session. Nothing is read behind another window.
    fn tick(&mut self, cx: &mut Context<Self>) {
        if !self.input.focused {
            return;
        }
        let mut seen = HashSet::new();
        let watched: Vec<SourceControlScope> = self
            .viewers
            .values()
            .filter_map(|viewer| viewer.watch.clone())
            .filter(|scope| seen.insert(StatusKey::of(scope)))
            .collect();
        for scope in watched {
            self.read(&scope, cx);
        }
        // A host without git or a usable shell can wait until the next folder or focus
        // change.
        let counted = self.count_watch.as_ref().is_some_and(|key| {
            self.counts
                .get(key)
                .is_none_or(|reading| reading.count != Some(None))
        });
        if counted {
            self.read_count(cx);
        }
    }

    // --- folds ---------------------------------------------------------------------------

    pub fn is_open(&self, key: &str) -> bool {
        let last = key.rsplit('|').next().unwrap_or(key);
        let folded = FOLDED_BY_DEFAULT.contains(&last);
        if self.toggled.contains(key) {
            folded
        } else {
            !folded
        }
    }

    pub fn toggle_fold(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.toggled.remove(key) {
            self.toggled.insert(key.to_owned());
        }
        cx.notify();
    }

    // --- what a commit changed -------------------------------------------------------------

    pub fn commit(&self, scope_key: &str, root: &str, hash: &str) -> Option<&CommitReading> {
        self.commits
            .get(&(scope_key.to_owned(), root.to_owned(), hash.to_owned()))
    }

    /// Read what a commit or a stash changed. What a commit changed never changes, so it is
    /// read once, when first opened; a reading that failed is tried again.
    pub fn read_commit(
        &mut self,
        scope: &SourceControlScope,
        root: &str,
        hash: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (scope.key.clone(), root.to_owned(), hash.to_owned());
        if self.frozen
            || self
                .commits
                .get(&key)
                .is_some_and(|reading| reading.pending || reading.data.is_some())
        {
            return;
        }
        self.commits.insert(
            key.clone(),
            CommitReading {
                pending: true,
                ..CommitReading::default()
            },
        );
        cx.notify();
        let backend = self.backend.clone();
        let target = scope.target.clone();
        cx.spawn(async move |this, cx| {
            let result = backend
                .source_control_commit(target, key.1.clone(), key.2.clone())
                .await;
            let _ = this.update(cx, |this, cx| {
                let reading = match result {
                    Ok(data) => CommitReading {
                        data: Some(data),
                        ..CommitReading::default()
                    },
                    Err(error) => CommitReading {
                        error: Some(error.message),
                        ..CommitReading::default()
                    },
                };
                this.commits.insert(key, reading);
                cx.notify();
            });
        })
        .detach();
    }

    // --- actions -------------------------------------------------------------------------

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    /// Keep a half-written commit message.
    pub fn set_message(&mut self, key: &str, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        if self.activity.message(key) != message {
            self.activity.set_message(key, message);
            cx.notify();
        }
    }

    /// Take a failure's notice away.
    pub fn dismiss(&mut self, key: &str, cx: &mut Context<Self>) {
        self.activity.dismiss(key);
        cx.notify();
    }

    /// Runs an action on one of the scope's repositories (`useRunSourceControlAction`). The
    /// answer carries the folders as they are after it, which replaces the views' reading at
    /// once; a failure stays under the repository with what git said. Resolves whether it
    /// worked.
    pub fn run_action(
        &mut self,
        scope: &SourceControlScope,
        root: &str,
        branch: Option<&str>,
        action: SourceControlAction,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let key = repository_key(&scope.key, root);
        let progress = action_progress(&action).unwrap_or("").to_owned();
        self.activity.started(&key, &progress);
        self.activity.failed(&key, None);
        cx.notify();
        let backend = self.backend.clone();
        let scope = scope.clone();
        let root = root.to_owned();
        let branch = branch.map(str::to_owned);
        cx.spawn(async move |this, cx| {
            let result = backend
                .source_control_action(
                    scope.target.clone(),
                    root.clone(),
                    action.clone(),
                    scope.folders.clone(),
                )
                .await;
            this.update(cx, |this, cx| {
                let done = match result {
                    Ok(result) => {
                        this.took_effect(&scope, result.status, cx);
                        // Open comparisons of the index or the working tree now show
                        // something else.
                        FileGenerations::bump(&scope.target, &root, cx);
                        if result.ok {
                            if let Some(said) = action_success(&action, branch.as_deref()) {
                                show_toast(Status::Success, said, cx);
                            }
                        } else {
                            this.activity.failed(
                                &key,
                                Some(ActionFailure {
                                    title: action_failure(&action),
                                    output: result.output,
                                }),
                            );
                        }
                        result.ok
                    }
                    Err(error) => {
                        this.activity.failed(
                            &key,
                            Some(ActionFailure {
                                title: action_failure(&action),
                                output: error.message,
                            }),
                        );
                        false
                    }
                };
                this.activity.finished(&key, &progress);
                cx.notify();
                done
            })
            .unwrap_or(false)
        })
    }

    /// An action ran on a host: readings of it under way are dropped, the others are read
    /// again when next shown, and the scope's own is replaced by what the action answered.
    fn took_effect(
        &mut self,
        scope: &SourceControlScope,
        status: Option<SourceControlStatusResponse>,
        cx: &mut Context<Self>,
    ) {
        for (key, reading) in &mut self.readings {
            if key.scope_key == scope.key {
                reading.fetch = None;
                reading.stale = true;
            }
        }
        for (key, reading) in &mut self.counts {
            if key.scope_key == scope.key {
                reading.fetch = None;
            }
        }
        if let Some(status) = status {
            let reading = self.readings.entry(StatusKey::of(scope)).or_default();
            reading.data = Some(status);
            reading.error = None;
            reading.updated = Some(Instant::now());
            reading.stale = false;
        }
        // Other folders of the host that a view shows now are read again at once.
        let watched: Vec<SourceControlScope> = self
            .viewers
            .values()
            .filter_map(|viewer| viewer.watch.clone())
            .filter(|watched| watched.key == scope.key)
            .collect();
        for watched in watched {
            self.ensure_fresh(&watched, cx);
        }
    }

    // --- what the views open ---------------------------------------------------------------

    /// A comparison opens beside the session's files, as VS Code opens a change: in a tab the
    /// next one takes over, until a double-click keeps it.
    pub fn open_diff(
        &mut self,
        scope: &SourceControlScope,
        root: &str,
        request: DiffRequest,
        keep: bool,
        cx: &mut Context<Self>,
    ) {
        let path = diff_tab_path(&DiffTab {
            target: scope.target.clone(),
            root: root.to_owned(),
            request,
        });
        cx.emit(SourceControlEvent::OpenEditor {
            tab_id: scope.tab_id.clone(),
            path,
            preview: !keep,
        });
    }

    pub fn open_file(
        &mut self,
        scope: &SourceControlScope,
        root: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        cx.emit(SourceControlEvent::OpenEditor {
            tab_id: scope.tab_id.clone(),
            path: repository_file_path(root, path, scope.local && self.input.windows),
            preview: false,
        });
    }

    // --- hosts ---------------------------------------------------------------------------

    /// "Turn off for this host". A sidebar host keeps the choice itself, where its editor
    /// shows it too; an address typed has no record, so Settings keeps a list of those.
    pub fn turn_off_host(&mut self, scope: &SourceControlScope, cx: &mut Context<Self>) {
        let Some(host) = &scope.host else {
            return;
        };
        if let Some(record) = &host.record {
            self.set_host_source_control(record.clone(), Some(false), cx);
            return;
        }
        cx.emit(SourceControlEvent::Prefs(PrefsChange {
            off_hosts: Some(with_host(&self.input.off_hosts, host)),
            remote: None,
        }));
    }

    /// "Turn on".
    pub fn turn_on_host(&mut self, scope: &SourceControlScope, cx: &mut Context<Self>) {
        let Some(host) = &scope.host else {
            return;
        };
        let remote = self.input.remote;
        if let Some(record) = &host.record {
            // Back to following Settings where that reads git on hosts; on for this one
            // where it does not.
            let value = if remote { None } else { Some(true) };
            self.set_host_source_control(record.clone(), value, cx);
            return;
        }
        cx.emit(SourceControlEvent::Prefs(PrefsChange {
            off_hosts: Some(without_host(&self.input.off_hosts, &host.key)),
            remote: (!remote).then_some(true),
        }));
    }

    /// Set a sidebar host's own choice; `None` follows Settings again
    /// (`useSetHostSourceControl`).
    pub fn set_host_source_control(
        &mut self,
        record: SourceControlHostRecord,
        value: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let patch = source_control_patch(value);
            let result = match &record {
                SourceControlHostRecord::Ssh { alias } => backend
                    .patch_ssh_host_metadata(alias, patch)
                    .await
                    .map(|metadata| HostWritten::Ssh(alias.clone(), Box::new(metadata))),
                SourceControlHostRecord::Profile { id } => backend
                    .patch_saved_host_metadata(id, patch)
                    .await
                    .map(|profile| HostWritten::Profile(Box::new(profile))),
            };
            let _ = this.update(cx, |this, cx| match result {
                Ok(written) => {
                    this.host_written(written);
                    this.reconcile(false, cx);
                    cx.emit(SourceControlEvent::HostsChanged);
                    cx.notify();
                }
                Err(error) => show_error_toast(error.message, cx),
            });
        })
        .detach();
    }

    /// The hub's own copy of the hosts says what was written at once, before the window
    /// reads them again.
    fn host_written(&mut self, written: HostWritten) {
        match written {
            HostWritten::Ssh(alias, metadata) => {
                if let Some(host) = self.ssh_hosts.iter_mut().find(|host| host.alias == alias) {
                    host.metadata = Some(*metadata);
                }
            }
            HostWritten::Profile(profile) => {
                if let Some(host) = self
                    .saved_profiles
                    .iter_mut()
                    .find(|host| host.id == profile.id)
                {
                    *host = *profile;
                }
            }
        }
    }

    // --- scenes and tests ------------------------------------------------------------------

    /// Read nothing from now on: what is shown is what [`Self::show_reading`] and
    /// [`Self::show_commit`] give.
    pub fn freeze(&mut self) {
        self.frozen = true;
        self.refresh = None;
    }

    pub fn show_reading(
        &mut self,
        scope: &SourceControlScope,
        status: SourceControlStatusResponse,
        cx: &mut Context<Self>,
    ) {
        let reading = self.readings.entry(StatusKey::of(scope)).or_default();
        reading.data = Some(status);
        reading.error = None;
        reading.fetch = None;
        reading.updated = Some(Instant::now());
        reading.stale = false;
        cx.notify();
    }

    pub fn show_commit(
        &mut self,
        scope_key: &str,
        root: &str,
        commit: SourceControlCommitResponse,
        cx: &mut Context<Self>,
    ) {
        self.commits.insert(
            (scope_key.to_owned(), root.to_owned(), commit.hash.clone()),
            CommitReading {
                data: Some(commit),
                ..CommitReading::default()
            },
        );
        cx.notify();
    }

    /// A failure as an action would have left it under the repository.
    pub fn show_failure(
        &mut self,
        key: &str,
        action: &SourceControlAction,
        output: &str,
        cx: &mut Context<Self>,
    ) {
        self.activity.failed(
            key,
            Some(ActionFailure {
                title: action_failure(action),
                output: output.to_owned(),
            }),
        );
        cx.notify();
    }

    /// Whether a reading of the scope is under way.
    pub fn fetching(&self, scope: &SourceControlScope) -> bool {
        self.reading(scope).is_some_and(Reading::fetching)
    }
}
