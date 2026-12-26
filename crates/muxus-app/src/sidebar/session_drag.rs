//! The drag of a session row to another place among the sessions of its host.
//! Port of `client/src/state/session-drag.ts`.
//!
//! Upstream keeps it in a store the rows read one by one, so only the two that a move of
//! the pointer concerns draw again: the one that loses the line and the one that gets it.
//! Here every change says whether it changed anything, which is when to draw again.

use crate::state::tab_state::Edge;

/// A kept session being dragged to another place among the sessions of its host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDragSource {
    /// The key of the host's record.
    pub host: String,
    pub session: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionDropTarget {
    pub session: String,
    pub edge: Edge,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionDrag {
    pub source: Option<SessionDragSource>,
    /// Where it would land, while it is over a session of the same host.
    pub target: Option<SessionDropTarget>,
}

impl SessionDrag {
    /// A session is picked up: nothing is aimed at yet.
    pub fn start(&mut self, source: SessionDragSource) -> bool {
        let started = Self {
            source: Some(source),
            target: None,
        };
        if *self == started {
            return false;
        }
        *self = started;
        true
    }

    /// The pointer is over another place, or over none.
    pub fn aim(&mut self, target: Option<SessionDropTarget>) -> bool {
        if self.target == target {
            return false;
        }
        self.target = target;
        true
    }

    /// The drag is over, dropped or not.
    pub fn end(&mut self) -> bool {
        if self.source.is_none() && self.target.is_none() {
            return false;
        }
        *self = Self::default();
        true
    }

    /// Whether the session of a row is the one being dragged.
    pub fn drags(&self, host: &str, session: &str) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.host == host && source.session == session)
    }

    /// The side of a session of `host` the dragged one would land on, when it is the one
    /// aimed at. Which of the session's rows draws the line is the row's to say.
    pub fn aimed_at(&self, host: &str, session: &str) -> Option<Edge> {
        let target = self.target.as_ref()?;
        let same_host = self
            .source
            .as_ref()
            .is_some_and(|source| source.host == host);
        (same_host && target.session == session).then_some(target.edge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The TypeScript build has no tests of the store; these follow its three actions and
    // the two things a row reads of it.

    const BUILD: &str = "ssh:build-01";

    fn source(session: &str) -> SessionDragSource {
        SessionDragSource {
            host: BUILD.into(),
            session: session.into(),
        }
    }

    fn target(session: &str, edge: Edge) -> Option<SessionDropTarget> {
        Some(SessionDropTarget {
            session: session.into(),
            edge,
        })
    }

    #[test]
    fn starts_with_nothing_aimed_at() {
        let mut drag = SessionDrag::default();
        assert!(drag.start(source("session:work")));
        assert_eq!(drag.source, Some(source("session:work")));
        assert_eq!(drag.target, None);
        // The same again changes nothing.
        assert!(!drag.start(source("session:work")));

        // Another drag starts over: what the last one aimed at is gone.
        drag.aim(target("session:logs", Edge::Before));
        assert!(drag.start(source("session:test")));
        assert_eq!(drag.target, None);
    }

    #[test]
    fn aims_only_when_the_place_changes() {
        let mut drag = SessionDrag::default();
        drag.start(source("session:work"));
        assert!(drag.aim(target("session:logs", Edge::Before)));
        assert!(!drag.aim(target("session:logs", Edge::Before)));
        assert!(drag.aim(target("session:logs", Edge::After)));
        assert!(drag.aim(target("session:test", Edge::After)));
        assert!(drag.aim(None));
        assert!(!drag.aim(None));
        assert_eq!(drag.source, Some(source("session:work")));
    }

    #[test]
    fn ends_once() {
        let mut drag = SessionDrag::default();
        assert!(!drag.end());
        drag.start(source("session:work"));
        drag.aim(target("session:logs", Edge::After));
        assert!(drag.end());
        assert_eq!(drag, SessionDrag::default());
        assert!(!drag.end());
        // Something aimed at with nothing dragged is cleared as well.
        drag.aim(target("session:logs", Edge::After));
        assert!(drag.end());
        assert_eq!(drag.target, None);
    }

    #[test]
    fn tells_a_row_whether_it_is_dragged_or_aimed_at() {
        let mut drag = SessionDrag::default();
        assert!(!drag.drags(BUILD, "session:work"));
        drag.start(source("session:work"));
        drag.aim(target("session:logs", Edge::After));
        assert!(drag.drags(BUILD, "session:work"));
        assert!(!drag.drags(BUILD, "session:logs"));
        assert!(!drag.drags("local", "session:work"));
        assert_eq!(drag.aimed_at(BUILD, "session:logs"), Some(Edge::After));
        assert_eq!(drag.aimed_at(BUILD, "session:work"), None);
        // A session of the same name on another host is not the one.
        assert_eq!(drag.aimed_at("local", "session:logs"), None);
    }
}
