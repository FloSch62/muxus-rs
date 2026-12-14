//! A recorded local shell under a flood, and a shell that exits while the window is behind
//! (`tests/unit/server/terminal-socket-flood.test.ts` with the real store, and
//! `terminal-socket-local-exit.test.ts`).

#![cfg(unix)]

mod support;

use std::time::Duration;

use muxus_core::api::{SessionLogStatus, SessionLoggingPolicyInput};
use muxus_core::protocol::{TerminalClientMessage, TerminalServerMessage};
use muxus_session::SessionEvent;
use muxus_store::history::SessionHistoryQuery;
use serde_json::json;
use support::{body, events_until, next_event, start};

fn connect(profile: serde_json::Value) -> TerminalClientMessage {
    body(json!({ "op": "connect", "profile": profile, "cols": 80, "rows": 24 }))
}

fn message(event: &SessionEvent) -> Option<&TerminalServerMessage> {
    match event {
        SessionEvent::Message(message) => Some(message),
        _ => None,
    }
}

fn is_ready(event: &SessionEvent) -> bool {
    matches!(message(event), Some(TerminalServerMessage::Ready { .. }))
}

/// Lines the flood prints: about 44 MB, enough to overflow the history write queue of a
/// terminal that does not wait for it.
const FLOOD_LINES: u32 = 5_000_000;

#[tokio::test]
async fn a_flood_in_a_recorded_local_shell_is_recorded_without_suspending_logging() {
    let sandbox = start().await;
    sandbox.without_free_space_reserve().await;
    // Parts large enough that rotation keeps every byte.
    sandbox
        .backend
        .put_session_logging_policy(
            "local",
            SessionLoggingPolicyInput {
                enabled: true,
                capture_input: false,
                max_part_bytes: 64 * 1024 * 1024,
                max_parts: 10,
                log_to_file: Some(false),
            },
        )
        .await
        .unwrap();
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "local", "shell": "/bin/sh" })));
    let setup = events_until(&handle, is_ready).await;
    let session_id = setup
        .iter()
        .find_map(|event| match message(event) {
            Some(TerminalServerMessage::LoggingState {
                enabled: true,
                session_id,
                ..
            }) => session_id.clone(),
            _ => None,
        })
        .expect("the local shell is recorded from the start");

    // awk, not seq: macOS seq prints large numbers in exponent form. The marker is assembled
    // by the shell, so the echoed command line never matches it.
    handle.send_data(
        format!(
            "awk 'BEGIN {{ for (i = 1; i <= {FLOOD_LINES}; i++) print i }}'; printf 'flood-%s\\n' done\r"
        )
        .into_bytes(),
    );
    let mut output = Vec::new();
    let mut logging_states = Vec::new();
    tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            match next_event(&handle).await {
                SessionEvent::Data(data) => {
                    output.extend_from_slice(&data);
                    let tail = &output[output.len().saturating_sub(64 + data.len())..];
                    if String::from_utf8_lossy(tail).contains("flood-done") {
                        return;
                    }
                }
                SessionEvent::Message(TerminalServerMessage::LoggingState {
                    enabled,
                    warning,
                    ..
                }) => logging_states.push((enabled, warning)),
                SessionEvent::Message(_) => {}
                SessionEvent::Closed { reason } => panic!("closed early: {reason:?}"),
            }
        }
    })
    .await
    .expect("the flood reaches the window");
    assert!(
        logging_states.is_empty(),
        "logging changed state during the flood: {logging_states:?}"
    );

    handle.send_data(b"exit\r".to_vec());
    events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    let last_line = FLOOD_LINES.to_string();
    let found = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let page = sandbox
                .backend
                .session_history(SessionHistoryQuery {
                    query: Some(last_line.clone()),
                    ..SessionHistoryQuery::default()
                })
                .await
                .unwrap();
            if let Some(summary) = page.sessions.into_iter().find(|s| s.id == session_id)
                && summary.status != SessionLogStatus::Active
            {
                return summary;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the last line of the flood is in history");
    assert_eq!(found.status, SessionLogStatus::Completed);
    // Everything the window showed, plus the status markers.
    assert!(
        found.raw_bytes >= output.len() as u64,
        "{} bytes recorded of {} shown",
        found.raw_bytes,
        output.len()
    );
    sandbox.stop().await;
}

#[tokio::test]
async fn sends_the_last_output_of_a_shell_that_exits_while_the_window_is_behind() {
    let sandbox = start().await;
    // More than the window takes before the transport pauses, then a line, and a last one
    // right before the exit.
    let program = "head -c 6000000 /dev/zero | tr '\\000' x; printf '\\nfirst\\n'; sleep 0.3; printf 'last\\n'";
    let handle = sandbox.backend.open_session(connect(json!({
        "kind": "local",
        "shell": "/bin/sh",
        "args": ["-c", program],
    })));
    events_until(&handle, is_ready).await;
    // The window takes nothing while the shell prints and exits.
    tokio::time::sleep(Duration::from_secs(3)).await;

    let mut output = Vec::new();
    let mut exited = false;
    loop {
        match next_event(&handle).await {
            SessionEvent::Data(data) => output.extend_from_slice(&data),
            SessionEvent::Message(TerminalServerMessage::Exit { .. }) => exited = true,
            SessionEvent::Message(_) => {}
            SessionEvent::Closed { .. } => break,
        }
    }
    assert!(exited);
    let tail = String::from_utf8_lossy(&output[output.len().saturating_sub(64)..]).into_owned();
    assert!(tail.contains("first") && tail.contains("last"), "{tail:?}");
    sandbox.stop().await;
}
