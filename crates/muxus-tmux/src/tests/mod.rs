//! The tests the TypeScript has for tmux, ported: `tests/unit/server/tmux.test.ts`
//! ([`protocol`]) and `tests/unit/server/tmux-panes.test.ts` ([`panes`]).

use std::time::Duration;

mod panes;
mod protocol;

const STAMP: &str = "1796800000";

/// The id Muxus knows something by that the fake's tmux calls `own`.
fn id(own: &str) -> String {
    format!("{STAMP}{own}")
}

/// Waits until something holds, as the tests of the TypeScript wait with `vi.waitFor`.
async fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    for _ in 0..600 {
        if holds() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never happened: {what}");
}

/// Whether a command line has all of these words, in any order.
fn has_all(words: &[String], wanted: &[&str]) -> bool {
    wanted
        .iter()
        .all(|wanted| words.iter().any(|word| word == wanted))
}
