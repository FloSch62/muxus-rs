//! The sessions the documentation's pictures show kept on the demo's build host
//! (`REX_SESSIONS` in `hack/capture-fakes.mjs`): what the capture answers for build-01, for
//! the scenes that show kept sessions without a server to read.

use muxus_core::rex::RexEnvironment;
use serde_json::{Value, json};

/// The demo host that has Rex; every other one has none.
pub const DEMO_REX_HOST: &str = "build-01";

/// The folder the build host's shell says it is in.
pub const DEMO_REX_FOLDER: &str = "/home/ci";

/// The Rex server of the demo's build host: one session of three terminals, one of which
/// waits for the person, and three sessions of one terminal each.
pub fn demo_rex_environment() -> RexEnvironment {
    let terminal = |id: &str, details: Value| {
        let mut terminal = json!({ "id": format!("block:{id}"), "label": "shell" });
        if let (Some(terminal), Some(details)) = (terminal.as_object_mut(), details.as_object()) {
            terminal.extend(details.clone());
        }
        terminal
    };
    let single = |id: &str, label: &str, details: Value| {
        json!({
            "id": format!("session:{id}"),
            "label": label,
            "activeWindow": format!("window:{id}"),
            "windows": [{
                "id": format!("window:{id}"),
                "label": "Window 1",
                "terminals": [terminal(id, details)],
                "layout": { "terminal": format!("block:{id}") },
            }],
        })
    };
    let build = terminal(
        "b1",
        json!({
            "title": "cargo build --release",
            "process": "cargo",
            "cwd": "~/src/edge",
            "status": { "state": "working", "app": "cargo", "progress": 64 },
        }),
    );
    let shell = terminal(
        "b2",
        json!({ "title": "ci@build-01: ~/src/edge", "process": "zsh", "cwd": "~/src/edge" }),
    );
    let rollout = terminal(
        "b3",
        json!({
            "title": "deploy.sh staging",
            "process": "deploy.sh",
            "cwd": "~/src/edge",
            "status": {
                "state": "blocked",
                "app": "deploy.sh",
                "message": "Roll out 2.15.0 to staging?",
            },
        }),
    );
    let said = json!({
        "version": "1.0.2",
        "running": true,
        "sessions": [
            {
                "id": "session:release",
                "label": "release-2.15",
                "activeWindow": "window:release",
                "windows": [{
                    "id": "window:release",
                    "label": "Window 1",
                    "focused": "block:b1",
                    "terminals": [build, shell, rollout],
                    "layout": {
                        "direction": "horizontal",
                        "ratio": 0.5,
                        "first": { "terminal": "block:b1" },
                        "second": {
                            "direction": "vertical",
                            "ratio": 0.5,
                            "first": { "terminal": "block:b2" },
                            "second": { "terminal": "block:b3" },
                        },
                    },
                }],
            },
            single(
                "nightly",
                "nightly-tests",
                json!({
                    "title": "pytest -x tests/integration",
                    "process": "pytest",
                    "cwd": "~/src/edge",
                    "status": { "state": "working", "app": "pytest", "progress": 31 },
                }),
            ),
            single(
                "notes",
                "notes",
                json!({ "title": "runbook.md", "process": "nvim", "cwd": "~/notes" }),
            ),
            single(
                "logs",
                "logs",
                json!({ "title": "journalctl -fu edge", "process": "journalctl", "cwd": "/var/log" }),
            ),
        ],
    });
    serde_json::from_value(said).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_build_host_keeps_four_sessions_and_one_waits_for_the_person() {
        let rex = demo_rex_environment();
        assert!(rex.running);
        let labels: Vec<&str> = rex.sessions.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["release-2.15", "nightly-tests", "notes", "logs"]);
        let terminals: Vec<usize> = rex.sessions.iter().map(|s| s.terminals().count()).collect();
        assert_eq!(terminals, [3, 1, 1, 1]);
        let waiting = rex
            .sessions
            .iter()
            .flat_map(|session| session.terminals())
            .filter(|terminal| {
                terminal
                    .status
                    .as_ref()
                    .is_some_and(|status| status.state == "blocked")
            })
            .count();
        assert_eq!(waiting, 1);
    }
}
