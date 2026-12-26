//! `tests/unit/client/rex-session-fixtures.ts`.

use muxus_core::protocol::SshProfile;
use muxus_core::rex::{RexSession, RexTerminalInfo, RexWindow};
use serde_json::{Value, json};

use super::GREEN;
use crate::features::environments::model::EnvironmentHost;

pub fn local() -> EnvironmentHost {
    EnvironmentHost::local()
}

pub fn build() -> EnvironmentHost {
    EnvironmentHost {
        key: "config:build-01".into(),
        label: "build-01".into(),
        profile: Some(SshProfile {
            use_config: Some(true),
            ..SshProfile::new("build-01")
        }),
        color: Some(GREEN.into()),
        ..EnvironmentHost::default()
    }
}

/// `value` with the fields of `extra` over its own.
pub fn with(mut value: Value, extra: Value) -> Value {
    for (name, field) in extra.as_object().expect("an object of fields") {
        value[name.as_str()] = field.clone();
    }
    value
}

pub fn terminal_json(id: &str, extra: Value) -> Value {
    with(
        json!({ "id": format!("block:{id}"), "label": "shell" }),
        extra,
    )
}

pub fn terminal(id: &str, extra: Value) -> RexTerminalInfo {
    serde_json::from_value(terminal_json(id, extra)).expect("a terminal")
}

pub fn window(value: Value) -> RexWindow {
    serde_json::from_value(value).expect("a window")
}

pub fn session(value: Value) -> RexSession {
    serde_json::from_value(value).expect("a session")
}

pub fn work_json() -> Value {
    json!({
        "id": "session:work",
        "label": "work",
        "activeWindow": "window:1",
        "windows": [
            {
                "id": "window:1",
                "label": "main",
                "focused": "block:b",
                "terminals": [
                    terminal_json("a", json!({ "process": "vim", "title": "notes.md" })),
                    terminal_json("b", json!({ "process": "bash" })),
                    terminal_json("c", json!({ "label": "logs" })),
                ],
                "layout": {
                    "direction": "horizontal",
                    "ratio": 0.3,
                    "first": { "terminal": "block:a" },
                    "second": {
                        "direction": "vertical",
                        "ratio": 0.6,
                        "first": { "terminal": "block:b" },
                        "second": { "terminal": "block:c" },
                    },
                },
            },
            {
                "id": "window:2",
                "label": "side",
                "terminals": [terminal_json("d", json!({}))],
                "layout": { "terminal": "block:d" },
            },
        ],
    })
}

/// A session with two windows: three terminals tiled in the first, one in the second.
pub fn work() -> RexSession {
    session(work_json())
}

pub fn single_json() -> Value {
    json!({
        "id": "session:one",
        "label": "deploys",
        "windows": [{
            "id": "window:9",
            "label": "w",
            "terminals": [terminal_json("x", json!({ "process": "bash" }))],
            "layout": { "terminal": "block:x" },
        }],
    })
}

pub fn single() -> RexSession {
    session(single_json())
}
