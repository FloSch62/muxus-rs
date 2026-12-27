//! When the forwards are asked for again (`client/src/forwarding-refresh.ts`,
//! `forwardsPollInterval` in `client/src/api/queries.ts`). A session's own forwards
//! start while it connects and end with it; rather than leave the panel and its badge a
//! poll behind, the lists are read again the moment a connection of the window comes or
//! goes, and once more when the server has let go of a closed one.

use std::time::Duration;

use muxus_core::api::{ForwardInfo, ForwardStatus};

/// `SETTLE_MS`: a closed session's transport and its forwards go a moment after its tab.
pub const SETTLE: Duration = Duration::from_millis(800);
/// `LIVE_STATE_POLL_MS`: how often the live lists are read while nothing is moving.
pub const LIVE_STATE_POLL: Duration = Duration::from_millis(5_000);
/// `FORWARDS_SETTLING_POLL_MS`: and while a forward is starting or reconnecting.
pub const FORWARDS_SETTLING_POLL: Duration = Duration::from_millis(1_000);

/// `liveConnectionsKey`: the SSH transports a window's tabs are on, as one value that
/// changes when they do.
pub fn live_connections_key<'a>(conn_ids: impl IntoIterator<Item = Option<&'a str>>) -> String {
    let mut ids: Vec<&str> = conn_ids
        .into_iter()
        .flatten()
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids.join("\n")
}

/// `forwardsPollInterval`: a forward is followed closely while it starts or reconnects.
pub fn forwards_poll_interval(forwards: &[ForwardInfo]) -> Duration {
    forwards_poll_interval_of(forwards.iter().map(|forward| forward.status))
}

/// [`forwards_poll_interval`] of the states alone.
pub fn forwards_poll_interval_of(statuses: impl IntoIterator<Item = ForwardStatus>) -> Duration {
    if statuses.into_iter().any(|status| {
        matches!(
            status,
            ForwardStatus::Starting | ForwardStatus::Reconnecting
        )
    }) {
        FORWARDS_SETTLING_POLL
    } else {
        LIVE_STATE_POLL
    }
}

#[cfg(test)]
mod tests {
    //! `tests/unit/client/forwarding-refresh.test.ts`.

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

    #[test]
    fn follows_a_forward_closely_while_it_starts_or_reconnects() {
        assert_eq!(
            forwards_poll_interval_of([ForwardStatus::Active, ForwardStatus::Starting]),
            Duration::from_millis(1_000)
        );
        assert_eq!(
            forwards_poll_interval_of([ForwardStatus::Reconnecting]),
            Duration::from_millis(1_000)
        );
    }

    #[test]
    fn falls_back_to_the_slow_poll_once_everything_has_settled() {
        assert_eq!(forwards_poll_interval(&[]), Duration::from_millis(5_000));
        assert_eq!(
            forwards_poll_interval_of([ForwardStatus::Active, ForwardStatus::Error]),
            Duration::from_millis(5_000)
        );
    }
}
