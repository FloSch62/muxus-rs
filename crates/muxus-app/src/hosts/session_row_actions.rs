//! What the rows beneath a host do, wherever the host is listed: in the sidebar and in
//! the hosts tab. Port of `client/src/session-row-actions.ts`.
//!
//! Upstream acts at once; here each function says what is to be done and whoever calls
//! does it: attach to a kept session, go to a tab, ask to close tabs, place a session among
//! the others of its host (`hosts::kept_hosts::KeptHosts::place_session`).

use muxus_core::tmux::{TmuxPane, TmuxSession};

use super::sidebar_sessions::{
    HostSessionRow, SessionNode, SessionStep, SidebarSessions, kept_session_neighbour,
};
use crate::features::tmux::records::ListedHost;
use crate::state::tab_state::Edge;

/// What a click or Enter on a row shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SessionRowOpening<'a> {
    /// A session a server keeps: attach to it, or go to the tab that shows it
    /// (`openListedRexSession(host, session)`).
    KeptSession {
        host: &'a ListedHost,
        session: &'a TmuxSession,
    },
    /// One terminal of such a session (`openListedRexSession(host, session, terminal)`).
    KeptTerminal {
        host: &'a ListedHost,
        session: &'a TmuxSession,
        terminal: &'a TmuxPane,
    },
    /// A tab of this window: go to it, connecting it again if it had ended (`goToTab`).
    GoToTab(&'a str),
}

/// Click or Enter: show what the row stands for, attaching or reconnecting where it takes
/// that (`openSessionRow`).
pub fn open_session_row(node: &SessionNode) -> SessionRowOpening<'_> {
    match &node.row {
        HostSessionRow::KeptSession { host, session, .. } => {
            SessionRowOpening::KeptSession { host, session }
        }
        HostSessionRow::KeptTerminal {
            host,
            session,
            terminal,
            ..
        } => SessionRowOpening::KeptTerminal {
            host,
            session,
            terminal,
        },
        HostSessionRow::Tab { tab_id, .. } => SessionRowOpening::GoToTab(tab_id),
    }
}

/// The tabs to ask to close for a row: those that show it. Whatever a server keeps goes on
/// running (`closeSessionRow`).
pub fn close_session_row(node: &SessionNode) -> Vec<String> {
    let ids: Vec<&String> = match &node.row {
        HostSessionRow::KeptSession { tab_ids, .. } => tab_ids.iter().collect(),
        HostSessionRow::KeptTerminal { tab_id, .. } => tab_id.iter().collect(),
        HostSessionRow::Tab { tab_id, .. } => vec![tab_id],
    };
    ids.into_iter()
        .filter(|id| !id.is_empty())
        .cloned()
        .collect()
}

/// Whether a kept session has another one to trade places with on that side
/// (`canMoveSessionRow`).
pub fn can_move_session_row(
    sessions: &SidebarSessions,
    node: &SessionNode,
    step: SessionStep,
) -> bool {
    kept_session_neighbour(sessions.by_key.get(&node.host_key), node, step).is_some()
}

/// Where a session goes among the sessions of its host: before or after another of them
/// (the arguments of `placeSession`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionPlacement {
    /// The key of the host's record.
    pub host_key: String,
    pub session: String,
    pub target: String,
    pub edge: Edge,
}

/// Move a kept session one place up or down among the sessions listed with it: where to
/// place it, or `None` for a row that is no session or has no neighbour on that side
/// (`moveSessionRow`).
pub fn move_session_row(
    sessions: &SidebarSessions,
    node: &SessionNode,
    step: SessionStep,
) -> Option<SessionPlacement> {
    let neighbour = kept_session_neighbour(sessions.by_key.get(&node.host_key), node, step)?;
    let HostSessionRow::KeptSession { host, session, .. } = &node.row else {
        return None;
    };
    let HostSessionRow::KeptSession {
        session: target, ..
    } = &neighbour.row
    else {
        return None;
    };
    Some(SessionPlacement {
        host_key: host.key.clone(),
        session: session.id.clone(),
        target: target.id.clone(),
        edge: match step {
            SessionStep::Up => Edge::Before,
            SessionStep::Down => Edge::After,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::hosts::kept_hosts::KeptHosts;
    use crate::hosts::sidebar_sessions::fixtures::{
        attached, build, listing, session, session_of, tab, terminal,
    };
    use crate::hosts::sidebar_sessions::{
        KeptListing, SidebarSessionsInput, SidebarTab, build_sidebar_sessions,
    };

    // The TypeScript build has no tests of these; they follow its functions branch by branch.

    const BUILD: &str = "ssh:build-01";

    fn listed(listings: &[KeptListing], tabs: &[SidebarTab]) -> SidebarSessions {
        let host_keys = HashSet::from([BUILD.to_owned()]);
        build_sidebar_sessions(SidebarSessionsInput {
            listings,
            host_keys: &host_keys,
            wsl_keys: None,
            tabs,
            active_id: None,
            needle: "",
            host_matches: None,
        })
    }

    /// build-01 with the sessions work (one terminal), logs (two) and test, and a tab of
    /// its own.
    fn everything() -> SidebarSessions {
        let logs = session_of("logs", vec![terminal("tail"), terminal("less")]);
        let listings = [listing(&build(), &[session("work"), logs, session("test")])];
        let tabs = [
            attached("t1", BUILD, "session:work", Some("block:work")),
            attached("t2", BUILD, "session:logs", Some("block:tail")),
            attached("t3", BUILD, "session:logs", Some("block:less")),
            tab("t4", BUILD),
        ];
        listed(&listings, &tabs)
    }

    #[test]
    fn opens_what_a_row_stands_for() {
        let all = everything();
        let rows = &all.by_key[BUILD].rows;
        let host = build();
        let SessionRowOpening::KeptSession {
            host: of,
            session: shown,
        } = open_session_row(&rows[0])
        else {
            panic!("expected a session");
        };
        assert_eq!((of, shown.id.as_str()), (&host, "session:work"));

        let SessionRowOpening::KeptTerminal {
            host: of,
            session: shown,
            terminal: pane,
        } = open_session_row(&rows[1].children[1])
        else {
            panic!("expected a terminal");
        };
        assert_eq!(
            (of, shown.id.as_str(), pane.id.as_str()),
            (&host, "session:logs", "block:less")
        );

        assert_eq!(open_session_row(&rows[3]), SessionRowOpening::GoToTab("t4"));
    }

    #[test]
    fn closes_the_tabs_that_show_a_row() {
        let all = everything();
        let rows = &all.by_key[BUILD].rows;
        assert_eq!(close_session_row(&rows[0]), ["t1"]);
        // Every tab of a session with several terminals, and one for a terminal of it.
        assert_eq!(close_session_row(&rows[1]), ["t2", "t3"]);
        assert_eq!(close_session_row(&rows[1].children[0]), ["t2"]);
        // Nothing shows it: there is nothing to close.
        assert!(close_session_row(&rows[2]).is_empty());
        assert_eq!(close_session_row(&rows[3]), ["t4"]);

        let unshown = listed(
            &[listing(
                &build(),
                &[session_of("logs", vec![terminal("tail"), terminal("less")])],
            )],
            &[],
        );
        assert!(close_session_row(&unshown.by_key[BUILD].rows[0].children[0]).is_empty());
    }

    #[test]
    fn moves_a_session_one_place_among_the_sessions_listed_with_it() {
        let all = everything();
        let rows = &all.by_key[BUILD].rows;
        let place = |session: &str, target: &str, edge| {
            Some(SessionPlacement {
                host_key: BUILD.into(),
                session: session.into(),
                target: target.into(),
                edge,
            })
        };
        assert!(!can_move_session_row(&all, &rows[0], SessionStep::Up));
        assert_eq!(move_session_row(&all, &rows[0], SessionStep::Up), None);
        assert!(can_move_session_row(&all, &rows[0], SessionStep::Down));
        assert_eq!(
            move_session_row(&all, &rows[0], SessionStep::Down),
            place("session:work", "session:logs", Edge::After)
        );
        assert_eq!(
            move_session_row(&all, &rows[1], SessionStep::Up),
            place("session:logs", "session:work", Edge::Before)
        );
        // The tab after the sessions is no place for one.
        assert!(!can_move_session_row(&all, &rows[2], SessionStep::Down));
        assert_eq!(move_session_row(&all, &rows[2], SessionStep::Down), None);
        // A terminal of a session and a tab move nowhere.
        for row in [&rows[1].children[0], &rows[3]] {
            for step in [SessionStep::Up, SessionStep::Down] {
                assert!(!can_move_session_row(&all, row, step));
                assert_eq!(move_session_row(&all, row, step), None);
            }
        }
    }

    #[test]
    fn a_move_is_one_the_record_of_the_host_takes() {
        let kept = listing(
            &build(),
            &[session("work"), session("logs"), session("test")],
        );
        let mut hosts = KeptHosts::default();
        hosts.keep(kept.record.clone());
        let all = listed(&[kept], &[]);
        let placement =
            move_session_row(&all, &all.by_key[BUILD].rows[2], SessionStep::Up).expect("a place");
        assert!(hosts.place_session(
            &placement.host_key,
            &placement.session,
            &placement.target,
            placement.edge
        ));
        assert_eq!(
            hosts.hosts[BUILD].session_order.as_deref(),
            Some(
                &[
                    "session:work".to_owned(),
                    "session:test".to_owned(),
                    "session:logs".to_owned()
                ][..]
            )
        );
    }

    #[test]
    fn a_row_of_a_host_that_lists_nothing_moves_nowhere() {
        let all = everything();
        let none = SidebarSessions::default();
        let row = &all.by_key[BUILD].rows[0];
        assert!(!can_move_session_row(&none, row, SessionStep::Down));
        assert_eq!(move_session_row(&none, row, SessionStep::Down), None);
    }
}
