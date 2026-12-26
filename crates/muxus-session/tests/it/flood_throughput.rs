//! How fast a local shell's flood passes through a session, with and without session logging
//! (docs/parity/terminal-perf.md). A measurement, not a test; release only:
//!
//!   hack/cargo-gate.sh test --release -p muxus-session --test it -- \
//!     --ignored --nocapture --test-threads 1 flood_throughput

#![cfg(unix)]

use crate::support;

use std::io::Write;
use std::time::{Duration, Instant};

use muxus_core::protocol::{TerminalClientMessage, TerminalServerMessage};
use muxus_session::SessionEvent;
use serde_json::json;
use support::{body, events_until, start};

struct Flood {
    bytes: u64,
    pieces: u64,
    seconds: f64,
    warning: Option<String>,
}

/// Run `command` in a local `/bin/sh` and time its output, from the first piece to the exit.
async fn flood(command: &str, logging: bool) -> Flood {
    let sandbox = start().await;
    if logging {
        sandbox
            .backend
            .put_session_logging_policy(
                "*",
                body(json!({
                    "enabled": true,
                    "captureInput": false,
                    "maxPartBytes": 64 * 1024 * 1024,
                    "maxParts": 10,
                })),
            )
            .await
            .unwrap();
    }
    let connect: TerminalClientMessage = body(json!({
        "op": "connect",
        "profile": { "kind": "local", "shell": "/bin/sh" },
        "cols": 200,
        "rows": 50,
    }));
    let handle = sandbox.backend.open_session(connect);
    events_until(&handle, |event| {
        matches!(
            event,
            SessionEvent::Message(TerminalServerMessage::Ready { .. })
        )
    })
    .await;
    handle.send_data(format!("stty -echo; sleep 0.2; {command}; exit\r").into_bytes());
    // The prompt and the echo of the line above come at once; the flood follows the pause.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while handle.try_next_event().is_some() {}
    let mut result = Flood {
        bytes: 0,
        pieces: 0,
        seconds: 0.0,
        warning: None,
    };
    let mut started = None;
    loop {
        match handle.next_event().await.expect("the session is open") {
            SessionEvent::Data(data) => {
                started.get_or_insert_with(Instant::now);
                result.bytes += data.len() as u64;
                result.pieces += 1;
            }
            SessionEvent::Message(TerminalServerMessage::LoggingState {
                warning: Some(warning),
                ..
            }) => result.warning = Some(warning),
            SessionEvent::Message(_) => {}
            SessionEvent::Closed { .. } => break,
        }
    }
    result.seconds = started.map_or(0.0, |started| started.elapsed().as_secs_f64());
    sandbox.stop().await;
    result
}

/// 50 MB of log-like text: lines of about 100 characters with a time, a level and a message.
fn log_file(directory: &std::path::Path) -> std::path::PathBuf {
    let path = directory.join("big.txt");
    let mut file = std::io::BufWriter::new(std::fs::File::create(&path).unwrap());
    let mut written = 0usize;
    let mut line = 0u64;
    while written < 50 * 1024 * 1024 {
        let text = format!(
            "2026-10-04T10:{:02}:{:02}.{:03}Z INFO  worker-{:02} request {line} handled in {} ms, {} bytes sent to the client\n",
            line / 60_000 % 60,
            line / 1000 % 60,
            line % 1000,
            line % 16,
            line % 97,
            line * 31 % 65_536,
        );
        file.write_all(text.as_bytes()).unwrap();
        written += text.len();
        line += 1;
    }
    file.flush().unwrap();
    path
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement for docs/parity/terminal-perf.md; run it in a release build"]
async fn flood_throughput() {
    let directory = tempfile::tempdir().unwrap();
    let log = log_file(directory.path());
    let streams = [
        ("seq", "seq 1 2000000".to_string()),
        ("cat", format!("cat {}", log.display())),
    ];
    for (name, command) in &streams {
        for logging in [false, true] {
            let mut best: Option<Flood> = None;
            for _ in 0..3 {
                let run = flood(command, logging).await;
                if best.as_ref().is_none_or(|best| run.seconds < best.seconds) {
                    best = Some(run);
                }
            }
            let best = best.unwrap();
            let megabytes = best.bytes as f64 / 1_000_000.0;
            println!(
                "{name:4} logging {:3}: {megabytes:6.1} MB in {:5.2} s, {:6.1} MB/s, {} pieces of {} bytes{}",
                if logging { "on" } else { "off" },
                best.seconds,
                megabytes / best.seconds,
                best.pieces,
                best.bytes / best.pieces.max(1),
                best.warning
                    .map(|warning| format!(" ({warning})"))
                    .unwrap_or_default(),
            );
        }
    }
}
