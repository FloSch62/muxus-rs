//! Whose files the file browser's second side shows (port of
//! `client/src/state/file-side.ts`, and of the sessions of `client/src/file-side-sources.ts`).
//!
//! The second side belongs to the window: it stays as it is while tabs are switched, so
//! files of one session can be copied to the next. It shows this computer's files until
//! another source is picked, and holds the connection of the session it shows, which then
//! outlasts its tab.
//!
//! Not ported: a saved host the side connects to by itself (`showHostFileSide`,
//! `reconnectFileSide`), which needs the window's sign-in questions.

use std::collections::HashMap;

use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ui::gpui_kit::{Context, Task};

use super::placement::{BrowserTabFacts, SftpPlace, file_browser_connection};
use super::services::services;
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
    pub profile: Option<SessionProfile>,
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
}

/// An open session, whose connection the second side shares.
#[derive(Clone, Debug, PartialEq)]
pub struct FileSideSession {
    pub conn_id: String,
    pub label: String,
    pub profile: Option<SessionProfile>,
    pub tab_id: Option<String>,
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
        let session = FileSideSession {
            conn_id,
            label: tab.title.clone(),
            // The dial has no `ssh` to run for a system OpenSSH session.
            profile: tab.profile.clone().filter(|_| !tab.facts.system_open_ssh),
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
}

/// One row of the picker.
#[derive(Clone, Debug, PartialEq)]
pub enum SideChoice {
    Local,
    Session(Box<FileSideSession>),
}

impl SideChoices {
    /// The row Enter takes: the first on show.
    pub fn first(&self) -> Option<SideChoice> {
        if self.local {
            return Some(SideChoice::Local);
        }
        self.own
            .iter()
            .chain(&self.others)
            .next()
            .cloned()
            .map(|session| SideChoice::Session(Box::new(session)))
    }
}

/// The rows of the picker: `sessions` as [`file_side_sessions`] lists them, `own` the
/// connection of the session the browser shows.
pub fn side_choices(sessions: &[FileSideSession], own: Option<&str>, filter: &str) -> SideChoices {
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
    }
}

/// The window's second side.
pub struct FileSideStore {
    side: FileSide,
    /// Holds the connection of the session on show; dropped, it lets go.
    held: Option<Task<()>>,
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
            tabs: Vec::new(),
            places: HashMap::new(),
        }
    }
}

impl FileSideStore {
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

    /// Show `side` in place of the current one, letting go of what that one held.
    fn replace(&mut self, side: FileSide) {
        self.held = None;
        self.side = side;
    }

    /// Show this computer's files, letting go of a host's.
    pub fn show_local(&mut self, cx: &mut Context<Self>) {
        self.replace(FileSide::local());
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
        self.replace(side.clone());
        match services(cx).backend.hold_sftp_window(&session.conn_id) {
            Ok(lease) => {
                self.held = Some(cx.spawn(async move |this, cx| {
                    lease.closed().await;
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
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/file-side.test.ts, without the hosts the side would connect
    //! to by itself.

    use super::*;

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

    #[test]
    fn lists_every_connection_with_files_once_the_session_on_show_first() {
        let mut no_sftp = tab("no-sftp", Some("conn-n"));
        no_sftp.facts.sftp_available = Some(false);
        let mut local = tab("local", None);
        local.facts.profile_kind = Some("local".into());
        let tabs = [
            tab("a", Some("conn-a")),
            tab("b", Some("conn-b")),
            tab("b2", Some("conn-b")),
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
        let all = side_choices(&sessions, Some("conn-1"), "");
        assert!(all.local);
        assert_eq!(all.own, Some(named("conn-1", "web-01")));
        assert_eq!(all.others, [named("conn-2", "db-01")]);
        assert_eq!(all.first(), Some(SideChoice::Local));
        // A local session has no server to show a second time.
        let local = side_choices(&sessions, None, "");
        assert_eq!(local.own, None);
        assert_eq!(local.others.len(), 2);
    }

    #[test]
    fn narrows_the_choices_to_what_is_typed_and_enter_takes_the_first() {
        let sessions = [named("conn-1", "web-01"), named("conn-2", "db-01")];
        let typed = side_choices(&sessions, Some("conn-1"), " DB ");
        assert!(!typed.local);
        assert_eq!(typed.own, None);
        assert_eq!(
            typed.first(),
            Some(SideChoice::Session(Box::new(named("conn-2", "db-01"))))
        );
        // "Same server" finds the session's own files.
        let same = side_choices(&sessions, Some("conn-1"), "same server");
        assert_eq!(
            same.first(),
            Some(SideChoice::Session(Box::new(named("conn-1", "web-01"))))
        );
        assert!(same.others.is_empty());
        assert_eq!(
            side_choices(&sessions, Some("conn-1"), "nothing").first(),
            None
        );
        assert!(side_choices(&sessions, None, "comp").local);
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
