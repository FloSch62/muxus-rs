//! Whose files the file browser's second side shows (port of
//! `client/src/state/file-side.ts`, and of the sessions of `client/src/file-side-sources.ts`).
//!
//! The second side belongs to the window: it stays as it is while tabs are switched, so
//! files of one session can be copied to the next. It shows this computer's files until
//! another source is picked, and holds the connection of the session it shows, which then
//! outlasts its tab.
//!
//! It also connects to a saved host by itself (`showHostFileSide`, `reconnectFileSide`): the
//! sign-in asks its questions through the window ([`FileSideEvent`]), and the connection is
//! the side's own, closed with the next pick.
//!
//! Every window has its own second side ([`side_store`]), as every window of the client has
//! its own store.

use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use muxus_core::api::{SavedHostProfile, SshConfigResponse};
use muxus_core::protocol::{SshProfile, TerminalClientMessage, TerminalServerMessage};
use muxus_session::{ApiError, Backend, SessionEvent, SessionHandle};
use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, Global, Subscription, Task, Window, WindowId,
};

use super::placement::{BrowserTabFacts, SftpPlace, file_browser_connection};
use super::services::services;
use crate::features::environments::model::environment_host_for_managed;
use crate::features::forwarding::start::{DialAnswer, DialError, DialPrompt};
use crate::features::settings::SettingsPrefs;
use crate::hosts::managed::{ManagedHost, ManagedHostGroup, group_managed_hosts};
use crate::model::SessionProfile;

/// What this computer's files are called.
pub const THIS_COMPUTER: &str = "This computer";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSideStatus {
    Connecting,
    Connected,
    Lost,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileSide {
    /// Tells sources apart, so each is shown where it was left.
    pub key: String,
    pub label: String,
    pub status: FileSideStatus,
    /// The connection its files come from; kept while lost, to tell it from the next one.
    pub conn_id: Option<String>,
    /// Why it is not connected.
    pub message: Option<String>,
    /// How to connect to it again; absent where only its tab can.
    pub profile: Option<SshProfile>,
    /// The tab whose connection it shares, and whose next one it joins.
    pub tab_id: Option<String>,
}

impl FileSide {
    /// This computer's files (`LOCAL_FILE_SIDE`).
    pub fn local() -> Self {
        Self {
            key: LOCAL_FILES_CONNECTION.into(),
            label: THIS_COMPUTER.into(),
            status: FileSideStatus::Connected,
            conn_id: Some(LOCAL_FILES_CONNECTION.into()),
            message: None,
            profile: None,
            tab_id: None,
        }
    }

    /// The connection whose files are on show; `None` while there is none.
    pub fn shown_connection(&self) -> Option<&str> {
        (self.status == FileSideStatus::Connected)
            .then_some(self.conn_id.as_deref())
            .flatten()
    }

    /// What stands in for the files of a side that is not connected (`FileSideStatus`).
    pub fn status_text(&self) -> String {
        match self.status {
            FileSideStatus::Connecting => format!("Connecting to {}…", self.label),
            _ => self
                .message
                .clone()
                .unwrap_or_else(|| "Not connected.".into()),
        }
    }

    /// Whether "Reconnect" stands under the status: a side that is not connecting, and
    /// that this window can connect by itself.
    pub fn offers_reconnect(&self) -> bool {
        self.status != FileSideStatus::Connecting && self.profile.is_some()
    }
}

/// An open session, whose connection the second side shares.
#[derive(Clone, Debug, PartialEq)]
pub struct FileSideSession {
    pub conn_id: String,
    pub label: String,
    pub profile: Option<SshProfile>,
    pub tab_id: Option<String>,
}

/// A host the second side connects to by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct FileSideHost {
    pub key: String,
    pub label: String,
    pub profile: SshProfile,
}

/// A host the second side can connect to: one Muxus's own SSH client reaches
/// (`fileSideHost`).
pub fn file_side_host(host: &ManagedHost) -> Option<FileSideHost> {
    let reached = environment_host_for_managed(host)?;
    if reached.uses_system_open_ssh() {
        return None;
    }
    Some(FileSideHost {
        profile: reached.profile?,
        key: reached.key,
        label: reached.label,
    })
}

/// The saved hosts to choose from, grouped as in every other picker
/// (`fileSideHostGroups`).
pub fn file_side_host_groups(
    config: Option<&SshConfigResponse>,
    saved: &[SavedHostProfile],
    filter: &str,
) -> Vec<ManagedHostGroup> {
    let hosts: Vec<_> = config
        .map(|config| config.hosts.as_slice())
        .unwrap_or_default()
        .iter()
        .filter(|entry| file_side_host(&ManagedHost::ssh((*entry).clone())).is_some())
        .cloned()
        .collect();
    let saved: Vec<_> = saved
        .iter()
        .filter(|entry| file_side_host(&ManagedHost::profile((*entry).clone())).is_some())
        .cloned()
        .collect();
    group_managed_hosts(
        &hosts,
        &saved,
        config
            .map(|config| config.files.as_slice())
            .unwrap_or_default(),
        config.map(|config| config.path.as_str()),
        filter,
    )
}

/// The connection a lost side goes along to: the next one of the tab whose session it shared.
pub fn next_connection(side: &FileSide, tabs: &[SideTab]) -> Option<String> {
    if side.status != FileSideStatus::Lost {
        return None;
    }
    let tab_id = side.tab_id.as_deref()?;
    let tab = tabs.iter().find(|tab| tab.id == tab_id)?;
    file_browser_connection(Some(&tab.facts))
        .filter(|next| Some(next.as_str()) != side.conn_id.as_deref())
}

pub fn file_side_session_key(session: &FileSideSession) -> String {
    format!(
        "session:{}",
        session.tab_id.as_deref().unwrap_or(&session.conn_id)
    )
}

/// What the picker knows of a tab.
#[derive(Clone, Debug, PartialEq)]
pub struct SideTab {
    pub id: String,
    pub title: String,
    pub facts: BrowserTabFacts,
    pub profile: Option<SessionProfile>,
}

/// The open SSH sessions with files, one for each connection: `own`, the session the browser
/// shows, comes first.
pub fn file_side_sessions(tabs: &[SideTab], own: Option<&FileSideSession>) -> Vec<FileSideSession> {
    let mut sessions: Vec<FileSideSession> = own.cloned().into_iter().collect();
    for tab in tabs {
        let Some(conn_id) = file_browser_connection(Some(&tab.facts)) else {
            continue;
        };
        if conn_id == LOCAL_FILES_CONNECTION || tab.facts.profile_kind.as_deref() != Some("ssh") {
            continue;
        }
        let known = sessions
            .iter()
            .position(|session| session.conn_id == conn_id);
        // The session's own entry learns from its tab how to connect again.
        if let Some(known) = known
            && sessions[known].tab_id.as_deref() != Some(tab.id.as_str())
        {
            continue;
        }
        let profile = match &tab.profile {
            // The dial has no `ssh` to run for a system OpenSSH session.
            _ if tab.facts.system_open_ssh => None,
            // The program it runs is no part of reaching its files.
            Some(SessionProfile::Ssh(profile)) => Some(SshProfile {
                environment: None,
                ..profile.clone()
            }),
            _ => None,
        };
        let session = FileSideSession {
            conn_id,
            label: tab.title.clone(),
            profile,
            tab_id: Some(tab.id.clone()),
        };
        match known {
            Some(known) => sessions[known] = session,
            None => sessions.push(session),
        }
    }
    sessions
}

/// What the picker offers, for what is typed into its search.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SideChoices {
    /// This computer's files.
    pub local: bool,
    /// The session's own files a second time: the same server, another folder.
    pub own: Option<FileSideSession>,
    /// The other open sessions.
    pub others: Vec<FileSideSession>,
    /// The saved hosts the side can connect to, in their folders.
    pub hosts: Vec<ManagedHostGroup>,
}

/// One row of the picker.
#[derive(Clone, Debug, PartialEq)]
pub enum SideChoice {
    Local,
    Session(Box<FileSideSession>),
    Host(Box<FileSideHost>),
}

impl SideChoices {
    /// The row Enter takes: the first on show.
    pub fn first(&self) -> Option<SideChoice> {
        if self.local {
            return Some(SideChoice::Local);
        }
        if let Some(session) = self.own.iter().chain(&self.others).next() {
            return Some(SideChoice::Session(Box::new(session.clone())));
        }
        let host = self.hosts.iter().flat_map(|group| &group.hosts).next()?;
        file_side_host(host).map(|host| SideChoice::Host(Box::new(host)))
    }
}

/// The rows of the picker: `sessions` as [`file_side_sessions`] lists them, `own` the
/// connection of the session the browser shows, `hosts` as [`file_side_host_groups`]
/// found them for the same `filter`.
pub fn side_choices(
    sessions: &[FileSideSession],
    own: Option<&str>,
    hosts: Vec<ManagedHostGroup>,
    filter: &str,
) -> SideChoices {
    let needle = filter.trim().to_lowercase();
    let matches = |label: &str| label.to_lowercase().contains(&needle);
    let own = sessions
        .iter()
        .find(|session| Some(session.conn_id.as_str()) == own);
    SideChoices {
        local: matches(THIS_COMPUTER),
        own: own
            .filter(|own| matches(&format!("{} same server", own.label)))
            .cloned(),
        others: sessions
            .iter()
            .filter(|session| Some(*session) != own && matches(&session.label))
            .cloned()
            .collect(),
        hosts,
    }
}

/// Something that ends later, on the thread that draws.
pub type Later<T> = Pin<Box<dyn Future<Output = T>>>;

/// Puts a question of a sign-in to the person and waits for the answer.
pub type AskSignIn = Box<dyn FnMut(DialPrompt) -> Later<DialAnswer>>;

/// A connection the side made by itself (`DialedConnection`).
pub struct Dialed {
    pub conn_id: String,
    /// Ends when the transport went away by itself, with the server's reason when it gave
    /// one. Dropped, it lets go of the connection.
    pub closed: Later<Option<String>>,
}

/// How the second side reaches the connections it shows. The backend answers
/// ([`BackendLinks`]); a test answers by itself.
pub trait SideLinks {
    /// `holdConnection`: keep the connection of an open session. What comes back ends when
    /// the connection is gone; dropped, it lets go.
    fn hold(&self, conn_id: &str) -> Result<Later<()>, ApiError>;

    /// `dialProfile`: an SSH transport with no terminal attached, with the sign-in round
    /// trips of a terminal. Dropped before it ends, it gives up on the dial and on its
    /// questions.
    fn dial(&self, profile: SshProfile, ask: AskSignIn) -> Later<Result<Dialed, DialError>>;
}

/// The connections of the backend.
pub struct BackendLinks {
    pub backend: Backend,
    /// The SSH keepalive preference, sent with a dial.
    pub keepalive_seconds: f64,
}

/// A shell-less dial that ends with whoever holds it: a handle only let go of would wait to
/// be attached again.
struct Held(SessionHandle);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl SideLinks for BackendLinks {
    fn hold(&self, conn_id: &str) -> Result<Later<()>, ApiError> {
        let lease = self.backend.hold_sftp_window(conn_id)?;
        Ok(Box::pin(async move {
            lease.closed().await;
        }))
    }

    fn dial(&self, profile: SshProfile, mut ask: AskSignIn) -> Later<Result<Dialed, DialError>> {
        let profile = SshProfile {
            // A disabled keepalive is left out, so a stale value can never outvote it.
            keepalive_interval_seconds: (self.keepalive_seconds > 0.)
                .then(|| self.keepalive_seconds.round() as u32),
            ..profile
        };
        let backend = self.backend.clone();
        Box::pin(async move {
            let held = Held(backend.open_session(TerminalClientMessage::Dial {
                profile,
                quiet: None,
            }));
            let mut last_status = String::new();
            let failed = |last_status: &str, otherwise: &str| DialError {
                message: if last_status.is_empty() {
                    otherwise.to_string()
                } else {
                    last_status.to_string()
                },
                cancelled: false,
            };
            let conn_id = loop {
                let Some(event) = held.0.next_event().await else {
                    return Err(failed(
                        &last_status,
                        "connection closed before it was ready",
                    ));
                };
                match event {
                    SessionEvent::Message(TerminalServerMessage::Status { message, .. }) => {
                        last_status = message;
                    }
                    SessionEvent::Message(TerminalServerMessage::AuthPrompt(info)) => {
                        match ask(DialPrompt::Auth(info)).await {
                            DialAnswer::Auth(Some(response)) => {
                                held.0.send(TerminalClientMessage::AuthResponse(response));
                            }
                            _ => {
                                return Err(DialError {
                                    message: "authentication cancelled".into(),
                                    cancelled: true,
                                });
                            }
                        }
                    }
                    SessionEvent::Message(TerminalServerMessage::HostKey(challenge)) => {
                        let accept = matches!(
                            ask(DialPrompt::HostKey(challenge)).await,
                            DialAnswer::HostKey(true)
                        );
                        held.0
                            .send(TerminalClientMessage::HostKeyResponse { accept });
                    }
                    SessionEvent::Message(TerminalServerMessage::Ready { conn_id, .. }) => {
                        break conn_id;
                    }
                    SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                        return Err(match message.filter(|message| !message.is_empty()) {
                            Some(message) => failed(&message, ""),
                            None => failed(&last_status, "connection failed"),
                        });
                    }
                    SessionEvent::Closed { .. } => {
                        return Err(failed(
                            &last_status,
                            "connection closed before it was ready",
                        ));
                    }
                    _ => {}
                }
            };
            Ok(Dialed {
                conn_id,
                closed: Box::pin(async move {
                    let mut reason = None;
                    loop {
                        match held.0.next_event().await {
                            Some(SessionEvent::Message(TerminalServerMessage::Exit {
                                message,
                                ..
                            })) => reason = message.filter(|message| !message.is_empty()),
                            Some(SessionEvent::Closed { .. }) | None => return reason,
                            Some(_) => {}
                        }
                    }
                }),
            })
        })
    }
}

/// What the second side asks of its window (`windowDialHandlers`).
pub enum FileSideEvent {
    /// A sign-in asks the person something; answer on `reply` (dropping it cancels).
    Prompt {
        /// Names the sign-in, for [`FileSideEvent::Withdraw`].
        key: String,
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
    /// The sign-in was given up on: its question, if one is still open, is taken back.
    Withdraw { key: String },
}

impl EventEmitter<FileSideEvent> for FileSideStore {}

/// The second sides of the windows that are open.
#[derive(Default)]
struct WindowSides {
    stores: HashMap<WindowId, Entity<FileSideStore>>,
    _closed: Option<Subscription>,
}

impl Global for WindowSides {}

/// The second side of the file browsers of `window`. It is the window's, whatever tab is in
/// front, and goes with it.
pub fn side_store(window: &Window, cx: &mut App) -> Entity<FileSideStore> {
    let id = window.window_handle().window_id();
    if let Some(store) = cx
        .try_global::<WindowSides>()
        .and_then(|sides| sides.stores.get(&id))
    {
        return store.clone();
    }
    let store = cx.new(|_| FileSideStore::default());
    if cx.default_global::<WindowSides>()._closed.is_none() {
        // A window that closes lets go of what its side held.
        let closed = cx.on_window_closed(|cx, id| {
            cx.default_global::<WindowSides>().stores.remove(&id);
        });
        cx.default_global::<WindowSides>()._closed = Some(closed);
    }
    cx.default_global::<WindowSides>()
        .stores
        .insert(id, store.clone());
    store
}

/// What the tab `tab_id` is called, in whichever window it is.
pub fn tab_title(tab_id: &str, cx: &App) -> Option<String> {
    cx.try_global::<WindowSides>()?
        .stores
        .values()
        .flat_map(|store| store.read(cx).tabs())
        .find(|tab| tab.id == tab_id)
        .map(|tab| tab.title.clone())
}

/// The window's second side.
pub struct FileSideStore {
    side: FileSide,
    /// Holds the connection on show, or the attempt at one; dropped, it lets go.
    held: Option<Task<()>>,
    /// The sign-in that may have a question open in the window.
    asking: Option<String>,
    /// Counts the sign-ins, to tell their questions apart.
    dials: u64,
    /// Where the connections come from; the backend's without one.
    links: Option<Rc<dyn SideLinks>>,
    /// The window's tabs, whose sessions the side can show.
    tabs: Vec<SideTab>,
    /// Where the side was left in each source's files, whichever session it is beside.
    places: HashMap<String, SftpPlace>,
}

impl Default for FileSideStore {
    fn default() -> Self {
        Self {
            side: FileSide::local(),
            held: None,
            asking: None,
            dials: 0,
            links: None,
            tabs: Vec::new(),
            places: HashMap::new(),
        }
    }
}

impl FileSideStore {
    /// A second side that gets its connections from `links`.
    pub fn with_links(links: Rc<dyn SideLinks>) -> Self {
        Self {
            links: Some(links),
            ..Self::default()
        }
    }

    fn links(&self, cx: &App) -> Rc<dyn SideLinks> {
        self.links.clone().unwrap_or_else(|| {
            Rc::new(BackendLinks {
                backend: services(cx).backend,
                keepalive_seconds: SettingsPrefs::global(cx).map_or(0., |prefs| {
                    prefs.read(cx).prefs().ssh_keepalive_interval_seconds
                }),
            })
        })
    }

    /// A test's own connections for a window's side.
    #[cfg(test)]
    pub(crate) fn use_links(&mut self, links: Rc<dyn SideLinks>) {
        self.links = Some(links);
    }

    pub fn side(&self) -> &FileSide {
        &self.side
    }

    pub fn tabs(&self) -> &[SideTab] {
        &self.tabs
    }

    /// The window's tabs as they are now. A session the side shares that comes back with
    /// another connection takes the side along.
    pub fn set_tabs(&mut self, tabs: Vec<SideTab>, cx: &mut Context<Self>) {
        self.tabs = tabs;
        if let Some(next) = next_connection(&self.side, &self.tabs) {
            let session = FileSideSession {
                conn_id: next,
                label: self.side.label.clone(),
                profile: self.side.profile.clone(),
                tab_id: self.side.tab_id.clone(),
            };
            self.show_session(&session, cx);
        }
        cx.notify();
    }

    /// Where the side was left in the files of the source with this key.
    pub fn place(&self, key: &str) -> Option<&SftpPlace> {
        self.places.get(key)
    }

    pub fn keep_place(&mut self, key: &str, place: SftpPlace) {
        self.places.insert(key.to_string(), place);
    }

    /// Show `side` in place of the current one, letting go of what that one held: its
    /// connection, or the attempt at one with the question it left open.
    fn replace(&mut self, side: FileSide, cx: &mut Context<Self>) {
        self.held = None;
        self.withdraw(cx);
        self.side = side;
    }

    /// Take back the question a sign-in may have left open in the window.
    fn withdraw(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.asking.take() {
            cx.emit(FileSideEvent::Withdraw { key });
        }
    }

    /// Show this computer's files, letting go of a host's.
    pub fn show_local(&mut self, cx: &mut Context<Self>) {
        self.replace(FileSide::local(), cx);
        cx.notify();
    }

    /// The side of an open session, as shown while its connection is there.
    pub fn session_side(session: &FileSideSession) -> FileSide {
        FileSide {
            key: file_side_session_key(session),
            label: session.label.clone(),
            status: FileSideStatus::Connected,
            conn_id: Some(session.conn_id.clone()),
            message: None,
            profile: session.profile.clone(),
            tab_id: session.tab_id.clone(),
        }
    }

    /// What a side shows once its connection is gone: it remembers what it showed.
    pub fn lost(side: &FileSide) -> FileSide {
        FileSide {
            status: FileSideStatus::Lost,
            message: Some("The connection was lost.".into()),
            ..side.clone()
        }
    }

    /// Show the files of an open session over its connection, which then outlasts its tab.
    pub fn show_session(&mut self, session: &FileSideSession, cx: &mut Context<Self>) {
        let side = Self::session_side(session);
        self.replace(side.clone(), cx);
        match self.links(cx).hold(&session.conn_id) {
            Ok(gone) => {
                self.held = Some(cx.spawn(async move |this, cx| {
                    gone.await;
                    let _ = this.update(cx, |this, cx| {
                        if this.side == side {
                            this.side = Self::lost(&side);
                            cx.notify();
                        }
                    });
                }));
            }
            // Gone already.
            Err(_) => self.side = Self::lost(&side),
        }
        cx.notify();
    }

    /// Connect to a host, asking for a sign-in where it is needed, and show its files
    /// (`showHostFileSide`). `tab_id` is the tab whose session the side showed before, which
    /// it goes along with again when that tab connects anew.
    pub fn show_host(
        &mut self,
        host: FileSideHost,
        tab_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let connecting = FileSide {
            key: host.key,
            label: host.label,
            status: FileSideStatus::Connecting,
            conn_id: None,
            message: None,
            profile: Some(host.profile.clone()),
            tab_id,
        };
        self.replace(connecting.clone(), cx);
        self.dials += 1;
        let key = format!("file-side:{}", self.dials);
        let links = self.links(cx);
        // What follows ends with the next pick: dropped, it gives up on the dial, or lets
        // go of the connection it made.
        self.held = Some(cx.spawn(async move |this, cx| {
            let declined = Rc::new(Cell::new(false));
            let ask: AskSignIn = Box::new({
                let (this, declined, mut cx) = (this.clone(), declined.clone(), cx.clone());
                move |prompt| {
                    let (reply, answer) = async_channel::bounded(1);
                    let cancelled = match &prompt {
                        DialPrompt::Auth(_) => DialAnswer::Auth(None),
                        DialPrompt::HostKey(_) => DialAnswer::HostKey(false),
                    };
                    let key = key.clone();
                    let asked = this.update(&mut cx, |this, cx| {
                        this.asking = Some(key.clone());
                        cx.emit(FileSideEvent::Prompt { key, prompt, reply });
                    });
                    let declined = declined.clone();
                    Box::pin(async move {
                        // A question nobody takes, or one taken back, is a cancelled one.
                        let answer = match asked {
                            Ok(()) => answer.recv().await.unwrap_or(cancelled),
                            Err(_) => cancelled,
                        };
                        declined.set(matches!(
                            answer,
                            DialAnswer::Auth(None) | DialAnswer::HostKey(false)
                        ));
                        answer
                    })
                }
            });
            match links.dial(host.profile, ask).await {
                Ok(Dialed { conn_id, closed }) => {
                    let shown = this.update(cx, |this, cx| {
                        this.asking = None;
                        this.side = FileSide {
                            status: FileSideStatus::Connected,
                            conn_id: Some(conn_id.clone()),
                            ..connecting.clone()
                        };
                        cx.notify();
                    });
                    if shown.is_err() {
                        return;
                    }
                    let reason = closed.await;
                    let _ = this.update(cx, |this, cx| {
                        let message = reason.unwrap_or_else(|| "The connection was lost.".into());
                        this.lose(&connecting, message, Some(conn_id), cx);
                    });
                }
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        let message = if declined.get() {
                            "The sign-in was cancelled.".into()
                        } else {
                            error.message
                        };
                        this.lose(&connecting, message, None, cx);
                    });
                }
            }
        }));
        cx.notify();
    }

    /// The side's own connection is gone, or was never made: it says why, and remembers
    /// what it was to show. Also takes back a question the failed attempt left open.
    fn lose(
        &mut self,
        connecting: &FileSide,
        message: String,
        conn_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.withdraw(cx);
        self.side = FileSide {
            status: FileSideStatus::Lost,
            message: Some(message),
            conn_id,
            ..connecting.clone()
        };
        cx.notify();
    }

    /// Connect to a lost side again (`reconnectFileSide`); nothing where only its tab can.
    pub fn reconnect(&mut self, cx: &mut Context<Self>) {
        if self.side.status != FileSideStatus::Lost {
            return;
        }
        let Some(profile) = self.side.profile.clone() else {
            return;
        };
        let host = FileSideHost {
            key: self.side.key.clone(),
            label: self.side.label.clone(),
            profile,
        };
        self.show_host(host, self.side.tab_id.clone(), cx);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    //! Port of tests/unit/client/file-side.test.ts. The leases and the dials are a test's
    //! own ([`Fake`]), as the client's tests mock `holdConnection` and `dialProfile`.

    use std::cell::RefCell;

    use gpui::TestAppContext;
    use muxus_core::protocol::AuthPromptInfo;

    use super::*;

    /// Says that it was dropped.
    struct Dropped(Rc<Cell<bool>>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    /// A lease taken out: what tells it that its connection is gone, and whether it was
    /// let go.
    pub(crate) struct Lease {
        pub(crate) conn_id: String,
        pub(crate) lose: async_channel::Sender<()>,
        pub(crate) released: Rc<Cell<bool>>,
    }

    /// A dial under way, answered by the test.
    pub(crate) struct Dial {
        pub(crate) profile: SshProfile,
        pub(crate) ask: Option<AskSignIn>,
        pub(crate) answer: async_channel::Sender<Result<&'static str, &'static str>>,
        /// The transport went away by itself (`onClosed`).
        pub(crate) gone: async_channel::Sender<Option<String>>,
        /// Given up on before it ended (`signal.aborted`).
        pub(crate) aborted: Rc<Cell<bool>>,
        /// The connection it made was let go (`close`).
        pub(crate) closed: Rc<Cell<bool>>,
    }

    /// Connections of a test's own, in place of the backend's.
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) leases: RefCell<Vec<Lease>>,
        pub(crate) dials: RefCell<Vec<Dial>>,
    }

    impl SideLinks for Fake {
        fn hold(&self, conn_id: &str) -> Result<Later<()>, ApiError> {
            let (lose, lost) = async_channel::bounded(1);
            let released = Rc::new(Cell::new(false));
            self.leases.borrow_mut().push(Lease {
                conn_id: conn_id.into(),
                lose,
                released: released.clone(),
            });
            let held = Dropped(released);
            Ok(Box::pin(async move {
                let _held = held;
                let _ = lost.recv().await;
            }))
        }

        fn dial(&self, profile: SshProfile, ask: AskSignIn) -> Later<Result<Dialed, DialError>> {
            let (answer, answered) = async_channel::bounded(1);
            let (gone, went) = async_channel::bounded(1);
            let (aborted, closed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
            self.dials.borrow_mut().push(Dial {
                profile,
                ask: Some(ask),
                answer,
                gone,
                aborted: aborted.clone(),
                closed: closed.clone(),
            });
            Box::pin(async move {
                let dialing = Dropped(aborted.clone());
                let answered = answered.recv().await;
                std::mem::forget(dialing);
                match answered {
                    Ok(Ok(conn_id)) => {
                        let held = Dropped(closed);
                        Ok(Dialed {
                            conn_id: conn_id.into(),
                            closed: Box::pin(async move {
                                let _held = held;
                                went.recv().await.ok().flatten()
                            }),
                        })
                    }
                    Ok(Err(message)) => Err(DialError {
                        message: message.into(),
                        cancelled: false,
                    }),
                    Err(_) => std::future::pending().await,
                }
            })
        }
    }

    /// The questions a side asked its window, each with where its answer goes.
    type Asked = Rc<RefCell<Vec<(String, async_channel::Sender<DialAnswer>)>>>;

    /// A second side on connections of the test's, and the questions it asked its window.
    struct Lab {
        store: Entity<FileSideStore>,
        links: Rc<Fake>,
        asked: Asked,
        withdrawn: Rc<RefCell<Vec<String>>>,
        _events: Subscription,
    }

    impl Lab {
        fn new(cx: &mut TestAppContext) -> Self {
            let links = Rc::new(Fake::default());
            let store = cx.new(|_| FileSideStore::with_links(links.clone()));
            let (asked, withdrawn) = (Rc::default(), Rc::default());
            let (questions, taken_back): (Rc<RefCell<Vec<_>>>, Rc<RefCell<Vec<_>>>) =
                (Rc::clone(&asked), Rc::clone(&withdrawn));
            let events = cx.update(|cx| {
                cx.subscribe(&store, move |_, event: &FileSideEvent, _| match event {
                    FileSideEvent::Prompt { key, reply, .. } => {
                        questions.borrow_mut().push((key.clone(), reply.clone()))
                    }
                    FileSideEvent::Withdraw { key } => taken_back.borrow_mut().push(key.clone()),
                })
            });
            Self {
                store,
                links,
                asked,
                withdrawn,
                _events: events,
            }
        }

        fn side(&self, cx: &mut TestAppContext) -> FileSide {
            cx.run_until_parked();
            self.store.read_with(cx, |store, _| store.side().clone())
        }

        fn show_session(&self, cx: &mut TestAppContext) {
            self.store
                .update(cx, |store, cx| store.show_session(&session(), cx));
        }

        fn show_host(&self, cx: &mut TestAppContext) {
            self.store
                .update(cx, |store, cx| store.show_host(host(), None, cx));
            cx.run_until_parked();
        }

        fn show_local(&self, cx: &mut TestAppContext) {
            self.store.update(cx, FileSideStore::show_local);
        }

        /// Answer the dial numbered `index`: a connection, or why there is none.
        fn answer(&self, index: usize, answer: Result<&'static str, &'static str>) {
            self.links.dials.borrow()[index]
                .answer
                .try_send(answer)
                .expect("a dial that waits");
        }
    }

    fn host() -> FileSideHost {
        FileSideHost {
            key: "ssh:web-02".into(),
            label: "web-02".into(),
            profile: SshProfile::new("web-02"),
        }
    }

    #[gpui::test]
    fn holds_the_connection_of_the_session_it_shows_and_lets_go_with_the_next_pick(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new(cx);
        lab.show_session(cx);
        let side = lab.side(cx);
        assert_eq!(side.key, file_side_session_key(&session()));
        assert_eq!(side.shown_connection(), Some("conn-1"));
        {
            let leases = lab.links.leases.borrow();
            assert_eq!(leases.len(), 1);
            assert_eq!(leases[0].conn_id, "conn-1");
            assert!(!leases[0].released.get());
        }
        lab.show_local(cx);
        cx.run_until_parked();
        assert!(lab.links.leases.borrow()[0].released.get());
        assert_eq!(lab.side(cx), FileSide::local());
    }

    #[gpui::test]
    fn remembers_the_session_it_showed_when_its_connection_is_lost(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_session(cx);
        cx.run_until_parked();
        lab.links.leases.borrow()[0].lose.try_send(()).unwrap();
        let side = lab.side(cx);
        assert_eq!(side.key, file_side_session_key(&session()));
        assert_eq!(side.status, FileSideStatus::Lost);
        assert_eq!(side.conn_id.as_deref(), Some("conn-1"));
        assert_eq!(side.tab_id.as_deref(), Some("tab-1"));
    }

    #[gpui::test]
    fn connects_to_a_host_and_closes_the_connection_with_the_next_pick(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        let side = lab.side(cx);
        assert_eq!(
            (side.key.as_str(), side.status),
            ("ssh:web-02", FileSideStatus::Connecting)
        );
        assert_eq!(
            lab.links.dials.borrow()[0].profile,
            SshProfile::new("web-02")
        );
        lab.answer(0, Ok("conn-2"));
        let side = lab.side(cx);
        assert_eq!(
            (side.key.as_str(), side.status),
            ("ssh:web-02", FileSideStatus::Connected)
        );
        assert_eq!(side.shown_connection(), Some("conn-2"));
        assert!(!lab.links.dials.borrow()[0].closed.get());
        lab.show_session(cx);
        cx.run_until_parked();
        assert!(lab.links.dials.borrow()[0].closed.get());
    }

    #[gpui::test]
    fn gives_up_on_a_connection_once_something_else_was_picked(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        assert!(!lab.links.dials.borrow()[0].aborted.get());
        lab.show_local(cx);
        cx.run_until_parked();
        assert!(lab.links.dials.borrow()[0].aborted.get());
        // The connection that comes up all the same has nobody waiting for it.
        assert!(
            lab.links.dials.borrow()[0]
                .answer
                .try_send(Ok("conn-2"))
                .is_err()
        );
        assert_eq!(lab.side(cx), FileSide::local());
    }

    #[gpui::test]
    fn says_why_a_host_could_not_be_reached_and_tries_again_when_asked(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        lab.answer(0, Err("no route to host"));
        let side = lab.side(cx);
        assert_eq!(side.status, FileSideStatus::Lost);
        assert_eq!(side.message.as_deref(), Some("no route to host"));
        assert_eq!(side.status_text(), "no route to host");
        assert!(side.offers_reconnect());

        lab.store.update(cx, FileSideStore::reconnect);
        let side = lab.side(cx);
        assert!(!side.offers_reconnect());
        assert_eq!(
            (side.key.as_str(), side.status),
            ("ssh:web-02", FileSideStatus::Connecting)
        );
        assert_eq!(side.status_text(), "Connecting to web-02…");
        lab.answer(1, Ok("conn-3"));
        let side = lab.side(cx);
        assert_eq!(side.status, FileSideStatus::Connected);
        assert_eq!(side.conn_id.as_deref(), Some("conn-3"));
    }

    #[gpui::test]
    fn names_a_cancelled_sign_in_not_the_last_thing_the_login_said(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        let mut ask = lab.links.dials.borrow_mut()[0]
            .ask
            .take()
            .expect("the questions");
        let answered = Rc::new(RefCell::new(None));
        let heard = answered.clone();
        let asking = ask(DialPrompt::Auth(AuthPromptInfo::default()));
        cx.foreground_executor()
            .spawn(async move { *heard.borrow_mut() = Some(asking.await) })
            .detach();
        cx.run_until_parked();
        let (key, reply) = lab.asked.borrow()[0].clone();
        reply.try_send(DialAnswer::Auth(None)).unwrap();
        cx.run_until_parked();
        assert_eq!(*answered.borrow(), Some(DialAnswer::Auth(None)));
        lab.answer(0, Err("Connecting to web-02 …"));
        let side = lab.side(cx);
        assert_eq!(side.status, FileSideStatus::Lost);
        assert_eq!(side.message.as_deref(), Some("The sign-in was cancelled."));
        // Also takes back a question the failed attempt left open.
        assert_eq!(*lab.withdrawn.borrow(), [key]);
    }

    #[gpui::test]
    fn takes_its_question_back_when_something_else_is_picked(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        let mut ask = lab.links.dials.borrow_mut()[0]
            .ask
            .take()
            .expect("the questions");
        let answered = Rc::new(RefCell::new(None));
        let heard = answered.clone();
        let asking = ask(DialPrompt::Auth(AuthPromptInfo::default()));
        cx.foreground_executor()
            .spawn(async move { *heard.borrow_mut() = Some(asking.await) })
            .detach();
        cx.run_until_parked();
        let key = lab.asked.borrow()[0].0.clone();
        assert!(lab.withdrawn.borrow().is_empty());
        lab.show_local(cx);
        cx.run_until_parked();
        assert_eq!(*lab.withdrawn.borrow(), [key]);
        // Whoever held the question lets go of it, which answers it as cancelled.
        lab.asked.borrow_mut().clear();
        cx.run_until_parked();
        assert_eq!(*answered.borrow(), Some(DialAnswer::Auth(None)));
    }

    #[gpui::test]
    fn leaves_a_newer_pick_alone_when_the_last_connection_goes_away(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        lab.answer(0, Ok("conn-2"));
        assert_eq!(lab.side(cx).status, FileSideStatus::Connected);
        lab.show_session(cx);
        let _ = lab.links.dials.borrow()[0]
            .gone
            .try_send(Some("gone".into()));
        let side = lab.side(cx);
        assert_eq!(side.status, FileSideStatus::Connected);
        assert_eq!(side.conn_id.as_deref(), Some("conn-1"));
    }

    #[gpui::test]
    fn says_why_its_own_connection_went_away_and_keeps_which_it_was(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_host(cx);
        lab.answer(0, Ok("conn-2"));
        assert_eq!(lab.side(cx).status, FileSideStatus::Connected);
        lab.links.dials.borrow()[0]
            .gone
            .try_send(Some("gone".into()))
            .unwrap();
        let side = lab.side(cx);
        assert_eq!(side.status, FileSideStatus::Lost);
        assert_eq!(side.message.as_deref(), Some("gone"));
        assert_eq!(side.conn_id.as_deref(), Some("conn-2"));
        assert!(side.profile.is_some());
    }

    #[gpui::test]
    fn is_brought_back_by_its_tab_alone_where_nothing_else_can_connect(cx: &mut TestAppContext) {
        let lab = Lab::new(cx);
        lab.show_session(cx);
        cx.run_until_parked();
        lab.links.leases.borrow()[0].lose.try_send(()).unwrap();
        assert_eq!(lab.side(cx).status, FileSideStatus::Lost);
        assert!(!lab.side(cx).offers_reconnect());
        lab.store.update(cx, FileSideStore::reconnect);
        assert_eq!(lab.side(cx).status, FileSideStatus::Lost);
        assert!(lab.links.dials.borrow().is_empty());
    }

    #[gpui::test]
    fn each_window_has_a_second_side_of_its_own(cx: &mut TestAppContext) {
        struct Empty;
        impl muxus_ui::gpui_kit::Render for Empty {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut Context<Self>,
            ) -> impl muxus_ui::gpui_kit::IntoElement {
                muxus_ui::gpui_kit::div()
            }
        }
        let first = cx.add_window(|_, _| Empty);
        let second = cx.add_window(|_, _| Empty);
        let store = |window: gpui::WindowHandle<Empty>, cx: &mut TestAppContext| {
            window
                .update(cx, |_, window, cx| side_store(window, cx))
                .unwrap()
        };
        let (one, two) = (store(first, cx), store(second, cx));
        assert_ne!(one.entity_id(), two.entity_id());
        assert_eq!(store(first, cx).entity_id(), one.entity_id());
        one.update(cx, |side, cx| {
            side.set_tabs(vec![tab("a", Some("conn-a"))], cx)
        });
        cx.update(|cx| {
            assert_eq!(tab_title("a", cx).as_deref(), Some("a"));
            assert!(two.read(cx).tabs().is_empty());
        });
        // A window that closes lets go of its side.
        let weak = one.downgrade();
        drop(one);
        first
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
        cx.update(|cx| assert_eq!(tab_title("a", cx), None));
    }

    fn session() -> FileSideSession {
        FileSideSession {
            conn_id: "conn-1".into(),
            label: "web-01".into(),
            profile: None,
            tab_id: Some("tab-1".into()),
        }
    }

    #[test]
    fn shows_this_computers_files_until_another_source_is_picked() {
        let store = FileSideStore::default();
        assert_eq!(store.side(), &FileSide::local());
        assert_eq!(store.side().label, "This computer");
        assert_eq!(store.side().shown_connection(), Some("local"));
    }

    #[test]
    fn shows_a_session_by_its_tab_and_over_its_connection() {
        let side = FileSideStore::session_side(&session());
        assert_eq!(side.key, "session:tab-1");
        assert_eq!(side.status, FileSideStatus::Connected);
        assert_eq!(side.shown_connection(), Some("conn-1"));
        // A session without a tab is told apart by its connection.
        let untabbed = FileSideSession {
            tab_id: None,
            ..session()
        };
        assert_eq!(file_side_session_key(&untabbed), "session:conn-1");
    }

    #[test]
    fn remembers_what_it_showed_when_the_connection_is_lost() {
        let lost = FileSideStore::lost(&FileSideStore::session_side(&session()));
        assert_eq!(lost.key, "session:tab-1");
        assert_eq!(lost.status, FileSideStatus::Lost);
        assert_eq!(lost.conn_id.as_deref(), Some("conn-1"));
        assert_eq!(lost.tab_id.as_deref(), Some("tab-1"));
        assert_eq!(lost.shown_connection(), None);
        assert_eq!(lost.status_text(), "The connection was lost.");
    }

    #[test]
    fn says_what_stands_in_for_the_files_of_a_side_without_a_connection() {
        let connecting = FileSide {
            status: FileSideStatus::Connecting,
            ..FileSideStore::session_side(&session())
        };
        assert_eq!(connecting.status_text(), "Connecting to web-01…");
        let silent = FileSide {
            status: FileSideStatus::Lost,
            ..FileSideStore::session_side(&session())
        };
        assert_eq!(silent.status_text(), "Not connected.");
    }

    fn tab(id: &str, conn_id: Option<&str>) -> SideTab {
        SideTab {
            id: id.into(),
            title: id.into(),
            facts: BrowserTabFacts {
                profile_kind: Some("ssh".into()),
                conn_id: conn_id.map(Into::into),
                status: "connected".into(),
                sftp_available: None,
                system_open_ssh: false,
            },
            profile: None,
        }
    }

    fn ssh_profile(target: &str) -> SessionProfile {
        serde_json::from_value(serde_json::json!({ "kind": "ssh", "target": target })).unwrap()
    }

    #[test]
    fn lists_every_connection_with_files_once_the_session_on_show_first() {
        let mut no_sftp = tab("no-sftp", Some("conn-n"));
        no_sftp.facts.sftp_available = Some(false);
        let mut local = tab("local", None);
        local.facts.profile_kind = Some("local".into());
        let mut b2 = tab("b2", Some("conn-b"));
        b2.profile = Some(ssh_profile("b2"));
        let tabs = [
            tab("a", Some("conn-a")),
            tab("b", Some("conn-b")),
            b2,
            tab("connecting", None),
            no_sftp,
            local,
        ];
        let own = FileSideSession {
            conn_id: "conn-b".into(),
            label: "b2".into(),
            profile: None,
            tab_id: Some("b2".into()),
        };
        let sessions = file_side_sessions(&tabs, Some(&own));
        let listed: Vec<(&str, Option<&str>)> = sessions
            .iter()
            .map(|session| (session.conn_id.as_str(), session.tab_id.as_deref()))
            .collect();
        assert_eq!(listed, [("conn-b", Some("b2")), ("conn-a", Some("a"))]);
        // The session's own entry learns from its tab how to connect again.
        assert_eq!(sessions[0].profile, Some(SshProfile::new("b2")));
    }

    #[test]
    fn cannot_dial_a_system_openssh_session_nor_what_a_session_runs() {
        let mut system = tab("system", Some("conn-s"));
        system.profile = Some(ssh_profile("system"));
        system.facts.system_open_ssh = true;
        let mut rex = tab("rex", Some("conn-r"));
        rex.profile = Some(
            serde_json::from_value(serde_json::json!({
                "kind": "ssh", "target": "rex", "environment": { "kind": "rex" }
            }))
            .unwrap(),
        );
        assert!(matches!(
            &rex.profile,
            Some(SessionProfile::Ssh(profile)) if profile.environment.is_some()
        ));
        let sessions = file_side_sessions(&[system, rex], None);
        assert_eq!(sessions[0].profile, None);
        assert_eq!(sessions[1].profile, Some(SshProfile::new("rex")));
    }

    #[test]
    fn offers_the_ssh_hosts_the_built_in_client_reaches() {
        use crate::model::HostMetadata;

        let entry = |alias: &str, system: bool| muxus_core::api::SshHostEntry {
            metadata: system.then(|| HostMetadata {
                system_open_ssh: Some(true),
                ..HostMetadata::default()
            }),
            ..crate::hosts::test_support::ssh_host(alias, None)
        };
        let saved = |id: &str, kind: &str| -> SavedHostProfile {
            let profile = match kind {
                "telnet" => serde_json::json!({ "kind": kind, "host": id }),
                _ => serde_json::json!({ "kind": kind, "target": id }),
            };
            serde_json::from_value(serde_json::json!({
                "id": id, "kind": kind, "name": id, "profile": profile,
                "metadata": { "profileId": id, "connectCount": 0 },
                "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z",
            }))
            .unwrap()
        };
        let config = SshConfigResponse {
            path: "/c".into(),
            files: vec!["/c".into()],
            hosts: vec![entry("web", false), entry("krb", true)],
            error: None,
        };
        let groups = file_side_host_groups(
            Some(&config),
            &[saved("nas", "ssh"), saved("switch", "telnet")],
            "",
        );
        let mut hosts: Vec<String> = groups
            .iter()
            .flat_map(|group| &group.hosts)
            .filter_map(file_side_host)
            .map(|host| host.label)
            .collect();
        hosts.sort();
        assert_eq!(hosts, ["nas", "web"]);
        // What is typed narrows them, and Enter takes the first where no session is left.
        let typed = file_side_host_groups(Some(&config), &[saved("nas", "ssh")], "na");
        let choices = side_choices(&[], None, typed, "na");
        assert!(!choices.local);
        let Some(SideChoice::Host(first)) = choices.first() else {
            panic!("a host first: {:?}", choices.first());
        };
        assert_eq!(
            (first.key.as_str(), first.label.as_str()),
            ("profile:nas", "nas")
        );
        assert_eq!(first.profile.profile_id.as_deref(), Some("nas"));
        // Without the saved hosts the picker still offers what is open.
        assert!(file_side_host_groups(None, &[], "").is_empty());
    }

    #[test]
    fn goes_along_when_the_session_it_shared_comes_back_with_another_connection() {
        let lost = FileSideStore::lost(&FileSideStore::session_side(&session()));
        // Its tab is still without a connection, or on the one that was lost.
        assert_eq!(next_connection(&lost, &[tab("tab-1", None)]), None);
        assert_eq!(
            next_connection(&lost, &[tab("tab-1", Some("conn-1"))]),
            None
        );
        // Another tab's connection is not its own.
        assert_eq!(
            next_connection(&lost, &[tab("tab-2", Some("conn-2"))]),
            None
        );
        assert_eq!(
            next_connection(&lost, &[tab("tab-1", Some("conn-2"))]).as_deref(),
            Some("conn-2")
        );
        // While it is connected, it stays where it is.
        let connected = FileSideStore::session_side(&session());
        assert_eq!(
            next_connection(&connected, &[tab("tab-1", Some("conn-2"))]),
            None
        );
    }

    fn named(conn_id: &str, label: &str) -> FileSideSession {
        FileSideSession {
            conn_id: conn_id.into(),
            label: label.into(),
            profile: None,
            tab_id: None,
        }
    }

    #[test]
    fn offers_this_computer_the_same_server_and_the_other_sessions() {
        let sessions = [named("conn-1", "web-01"), named("conn-2", "db-01")];
        let all = side_choices(&sessions, Some("conn-1"), Vec::new(), "");
        assert!(all.local);
        assert_eq!(all.own, Some(named("conn-1", "web-01")));
        assert_eq!(all.others, [named("conn-2", "db-01")]);
        assert_eq!(all.first(), Some(SideChoice::Local));
        // A local session has no server to show a second time.
        let local = side_choices(&sessions, None, Vec::new(), "");
        assert_eq!(local.own, None);
        assert_eq!(local.others.len(), 2);
    }

    #[test]
    fn narrows_the_choices_to_what_is_typed_and_enter_takes_the_first() {
        let sessions = [named("conn-1", "web-01"), named("conn-2", "db-01")];
        let typed = side_choices(&sessions, Some("conn-1"), Vec::new(), " DB ");
        assert!(!typed.local);
        assert_eq!(typed.own, None);
        assert_eq!(
            typed.first(),
            Some(SideChoice::Session(Box::new(named("conn-2", "db-01"))))
        );
        // "Same server" finds the session's own files.
        let same = side_choices(&sessions, Some("conn-1"), Vec::new(), "same server");
        assert_eq!(
            same.first(),
            Some(SideChoice::Session(Box::new(named("conn-1", "web-01"))))
        );
        assert!(same.others.is_empty());
        assert_eq!(
            side_choices(&sessions, Some("conn-1"), Vec::new(), "nothing").first(),
            None
        );
        assert!(side_choices(&sessions, None, Vec::new(), "comp").local);
    }

    #[test]
    fn lists_the_open_sessions_where_the_browser_shows_none_of_them() {
        let tabs = [tab("a", Some("conn-a")), tab("b", Some("conn-b"))];
        let sessions = file_side_sessions(&tabs, None);
        assert_eq!(
            sessions
                .iter()
                .map(|session| session.label.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
    }
}
