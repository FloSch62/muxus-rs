//! `MUXUS_SCENE=rex`: the documentation's picture of kept sessions (`rex.png`, the `rex`
//! shot of `hack/capture.mjs`): build-01 is connected and its Rex server keeps four
//! sessions, which its row lists with what their programs report.
//!
//! The sessions are the ones the capture answers for the build host (`REX_SESSIONS` in
//! `hack/capture-fakes.mjs`); nothing is read from a server.

use std::collections::HashMap;

use muxus_app::features::environments::model::{environment_badges, environment_host_for_managed};
use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::sidebar_sessions::{KeptLink, KeptLinkState};
use muxus_core::environments::HostEnvironment;
use muxus_core::rex::RexEnvironment;
use muxus_ui::gpui_kit::Context;
use serde_json::{Value, json};

use crate::ui::environments::SidebarMarks;
use crate::ui::shell::AppShell;
use crate::ui::sidebar::now_ms;

/// The host whose Rex server the picture shows.
pub(crate) const HOST: &str = "build-01";

/// The folder the build host's shell says it is in, which the row of its tab shows.
pub(crate) const FOLDER: &str = "/home/ci";

/// What the build host's Rex server keeps running.
fn kept_sessions() -> Value {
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
    json!({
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
    })
}

/// Hand the window what a reading of the build host would have found: its record among the
/// hosts that keep sessions, read just now over a live connection, and the mark at the end
/// of its row.
pub(crate) fn set_up(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Ok(rex) = serde_json::from_value::<RexEnvironment>(kept_sessions()) else {
        return;
    };
    let host = shell
        .catalog
        .ssh
        .hosts
        .iter()
        .find(|host| host.alias == HOST)
        .cloned()
        .map(ManagedHost::ssh);
    let Some(host) = host.as_ref().and_then(environment_host_for_managed) else {
        return;
    };
    let mut hosts = RexHosts::default();
    let found = KeptFound {
        rex: Found::Read(rex.clone()),
        tmux: Found::Absent,
    };
    hosts.remember(&host, &found, now_ms());
    let links = HashMap::from([(host.key.clone(), KeptLink::of(KeptLinkState::Live))]);
    shell.set_kept_hosts(&hosts.stored(), links, cx);
    let marks = SidebarMarks {
        marks: HashMap::from([(
            host.key.clone(),
            environment_badges(&[HostEnvironment::Rex(rex)]),
        )]),
        ..SidebarMarks::default()
    };
    shell
        .sidebar
        .update(cx, |sidebar, cx| sidebar.set_environment_marks(marks, cx));
}
