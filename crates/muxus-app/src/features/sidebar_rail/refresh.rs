//! `client/src/forwarding-refresh.ts` and `forwardsPollInterval`: a session's own
//! forwards start while it connects and end with it, and the backend only says so
//! when asked. Rather than leave the forwarding panel a poll behind, the window asks
//! again the moment one of its connections comes or goes.

use std::collections::BTreeSet;
use std::time::Duration;

use muxus_core::api::{ForwardInfo, ForwardStatus};

/// A closed session's transport and its forwards go a moment after its tab.
pub const SETTLE: Duration = Duration::from_millis(800);
/// Forwards on their way up or back are followed this closely.
pub const FORWARDS_SETTLING_POLL: Duration = Duration::from_secs(1);
/// Everything settled: the slow poll of the live lists.
pub const LIVE_STATE_POLL: Duration = Duration::from_secs(5);

/// The SSH transports this window's tabs are on, as one value that changes when they do.
pub fn live_connections_key<'a>(conn_ids: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let ids: BTreeSet<&str> = conn_ids.into_iter().flatten().collect();
    ids.into_iter().collect::<Vec<_>>().join("\n")
}

/// How soon to ask for the forwards again. One on its way up or back is about to
/// change state, so it is followed closely until it has settled.
pub fn forwards_poll_interval(forwards: Option<&[ForwardInfo]>) -> Duration {
    let settling = forwards.is_some_and(|forwards| {
        forwards.iter().any(|forward| {
            matches!(
                forward.status,
                ForwardStatus::Starting | ForwardStatus::Reconnecting
            )
        })
    });
    if settling {
        FORWARDS_SETTLING_POLL
    } else {
        LIVE_STATE_POLL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_when_a_session_connects_and_again_when_it_ends() {
        let idle = live_connections_key([None]);
        let connected = live_connections_key([Some("conn-1")]);
        assert_ne!(connected, idle);
        assert_eq!(live_connections_key([None]), idle);
    }

    #[test]
    fn stays_the_same_while_tabs_only_move_or_share_a_connection() {
        let key = live_connections_key([Some("conn-1"), Some("conn-2")]);
        assert_eq!(live_connections_key([Some("conn-2"), Some("conn-1")]), key);
        assert_eq!(
            live_connections_key([Some("conn-1"), Some("conn-2"), Some("conn-1")]),
            key
        );
        assert_eq!(
            live_connections_key([Some("conn-1"), None, Some("conn-2")]),
            key
        );
    }

    #[test]
    fn tells_a_reconnect_apart_which_comes_back_on_a_new_transport() {
        assert_ne!(
            live_connections_key([Some("conn-1")]),
            live_connections_key([Some("conn-2")])
        );
    }

    fn forward(status: ForwardStatus) -> ForwardInfo {
        serde_json::from_value(serde_json::json!({
            "id": "f1",
            "connId": "c1",
            "origin": "manual",
            "lifecycle": "session",
            "type": "local",
            "bindPort": 8080,
            "targetHost": "localhost",
            "targetPort": 80,
            "status": serde_json::to_value(status).unwrap(),
        }))
        .unwrap()
    }

    #[test]
    fn follows_a_forward_closely_while_it_starts_or_reconnects() {
        let starting = [
            forward(ForwardStatus::Active),
            forward(ForwardStatus::Starting),
        ];
        assert_eq!(
            forwards_poll_interval(Some(&starting)),
            Duration::from_secs(1)
        );
        let reconnecting = [forward(ForwardStatus::Reconnecting)];
        assert_eq!(
            forwards_poll_interval(Some(&reconnecting)),
            Duration::from_secs(1)
        );
    }

    #[test]
    fn falls_back_to_the_slow_poll_once_everything_has_settled() {
        assert_eq!(forwards_poll_interval(None), Duration::from_secs(5));
        assert_eq!(forwards_poll_interval(Some(&[])), Duration::from_secs(5));
        let settled = [
            forward(ForwardStatus::Active),
            forward(ForwardStatus::Error),
        ];
        assert_eq!(
            forwards_poll_interval(Some(&settled)),
            Duration::from_secs(5)
        );
    }
}
