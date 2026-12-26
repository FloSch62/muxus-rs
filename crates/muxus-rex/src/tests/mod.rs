//! The ports of upstream's unit tests that need a server, against [`crate::testing::FakeRex`]:
//! one file for each of `tests/unit/server/rex-*.test.ts`, one test for each of their cases,
//! under the name the case has upstream.

#![cfg(unix)]

mod rex_hosts;
mod rex_protocol;
mod rex_terminal;

use std::time::{Duration, Instant};

use crate::protocol::RexClientInfo;

/// How the tests introduce themselves to a server.
fn client() -> RexClientInfo {
    RexClientInfo {
        name: "Muxus".into(),
        version: "0.0.0-test".into(),
        label: None,
    }
}

/// Wait until `check` holds (`expect.poll`): asked every few milliseconds, for a few
/// seconds at most.
async fn eventually(what: &str, check: impl FnMut() -> bool) {
    eventually_within(Duration::from_secs(3), what, check).await;
}

async fn eventually_within(limit: Duration, what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "waited in vain: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait(milliseconds: u64) {
    tokio::time::sleep(Duration::from_millis(milliseconds)).await;
}

/// What the client answers a request the server passed on, which it does before long.
async fn answered(asked: impl Future<Output = serde_json::Value>) -> serde_json::Value {
    tokio::time::timeout(Duration::from_secs(3), asked)
        .await
        .expect("the client answers")
}
