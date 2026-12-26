//! What the programs in a Rex terminal report about themselves with OSC 7501, as the server
//! keeps it: one record per report id (`server/src/rex/program-status.ts`).
//!
//! A record is the server's JSON object: `id`, `state`, `kind`, `app`, `effective_app`,
//! `title`, `msg`, `progress` and `updated_at`.

use base64::Engine;
use muxus_core::collate::locale_compare;
use muxus_core::js;
use serde_json::Value;

/// The states that say what a program is doing now. Done and failed say what it did.
const LIVE_STATES: [&str; 2] = ["working", "blocked"];
const KINDS: [&str; 3] = ["permission", "question", "auth"];
/// A window drops a report whose text is longer than this.
const MAX_TITLE_BYTES: usize = 192;
const MAX_MSG_BYTES: usize = 2048;
const MAX_ID_CHARS: usize = 128;

/// A string field that is not empty.
fn word<'a>(record: &'a Value, key: &str) -> Option<&'a str> {
    record.get(key)?.as_str().filter(|text| !text.is_empty())
}

/// `[A-Za-z0-9_.+-]{1,32}`: what a window takes for a program's name.
fn is_app(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'+' | b'-'))
}

/// What a window takes for an id: up to eight such names joined by `/`.
fn is_id(value: &str) -> bool {
    let mut parts = 0;
    value.split('/').all(|part| {
        parts += 1;
        is_app(part)
    }) && parts <= 8
}

/// Text without control characters, cut between characters to at most `max_bytes` of UTF-8, as base64.
fn encoded(record: &Value, key: &str, max_bytes: usize) -> Option<String> {
    let cleaned: String = word(record, key)?
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = js::js_trim(&cleaned);
    let mut end = 0;
    for (at, character) in text.char_indices() {
        if at + character.len_utf8() > max_bytes {
            break;
        }
        end = at + character.len_utf8();
    }
    (end > 0).then(|| base64::engine::general_purpose::STANDARD.encode(&text[..end]))
}

fn report(record: &Value) -> Option<String> {
    let id = word(record, "id");
    // A window drops a report whose id it cannot read, so such a record is not sent.
    if let Some(id) = id
        && (js::utf16_len(id) > MAX_ID_CHARS || !is_id(id))
    {
        return None;
    }
    let state = record.get("state")?.as_str()?;
    let mut pairs = vec![format!("state={state}")];
    if let Some(id) = id {
        pairs.push(format!("id={id}"));
    }
    if state == "blocked"
        && let Some(kind) = word(record, "kind").filter(|kind| KINDS.contains(kind))
    {
        pairs.push(format!("kind={kind}"));
    }
    if let Some(progress) = record.get("progress").and_then(Value::as_f64)
        && progress.fract() == 0.0
        && (0.0..=100.0).contains(&progress)
    {
        pairs.push(format!("progress={}", progress as u8));
    }
    if let Some(app) = word(record, "effective_app")
        .or_else(|| word(record, "app"))
        .filter(|app| is_app(app))
    {
        pairs.push(format!("app={app}"));
    }
    if let Some(title) = encoded(record, "title", MAX_TITLE_BYTES) {
        pairs.push(format!("title={title}"));
    }
    if let Some(msg) = encoded(record, "msg", MAX_MSG_BYTES) {
        pairs.push(format!("msg={msg}"));
    }
    Some(format!("\x1b]7501;{}\x1b\\", pairs.join(":")))
}

/// The reports that tell a window what the programs in a terminal are doing right now: those
/// that work, and those that wait for the person. A window learns of them from the
/// terminal's output, and a window that attaches after a program reported would not know of
/// it until the program reports again. These are the server's records written as the
/// programs wrote them, oldest first, to follow the screen a window is drawn.
pub fn live_status_reports(records: Option<&[Value]>) -> String {
    let mut live: Vec<&Value> = records
        .unwrap_or_default()
        .iter()
        .filter(|record| {
            record
                .get("state")
                .and_then(Value::as_str)
                .is_some_and(|state| LIVE_STATES.contains(&state))
        })
        .collect();
    live.sort_by(|a, b| {
        locale_compare(
            word(a, "updated_at").unwrap_or(""),
            word(b, "updated_at").unwrap_or(""),
        )
    });
    live.into_iter().filter_map(report).collect()
}

#[cfg(test)]
mod tests {
    //! Port of `tests/unit/server/rex-program-status.test.ts`. The upstream test reads the
    //! reports back with the window's own parser; here they are taken apart by hand, with the
    //! same limits the parser has.
    use super::*;
    use serde_json::json;

    /// The reports in a piece of output, as a window's parser takes them: the pairs of
    /// each, its texts decoded.
    fn read(output: &str) -> Vec<Value> {
        let mut records = Vec::new();
        let mut rest = output;
        while let Some(start) = rest.find("\x1b]7501;") {
            let body = &rest[start + 7..];
            let end = body.find("\x1b\\").expect("a terminated report");
            let mut record = serde_json::Map::new();
            record.insert("id".into(), json!(""));
            for pair in body[..end].split(':') {
                let (key, value) = pair.split_once('=').expect("key=value");
                let value = match key {
                    "title" | "msg" => {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(value)
                            .expect("base64");
                        json!(String::from_utf8(bytes).expect("utf-8"))
                    }
                    "progress" => json!(value.parse::<u32>().expect("a number")),
                    _ => json!(value),
                };
                record.insert(key.into(), value);
            }
            records.push(Value::Object(record));
            rest = &body[end + 2..];
        }
        records
    }

    #[test]
    fn reads_back_as_the_records_the_programs_reported() {
        let output = live_status_reports(Some(&[
            json!({
                "id": "review/tests",
                "state": "blocked",
                "kind": "permission",
                "app": "make",
                "effective_app": "runner",
                "title": "Tests · ünïcode",
                "msg": "Run the tests?",
                "updated_at": "2026-01-01T10:00:05Z",
            }),
            json!({ "id": "build", "state": "working", "progress": 40, "app": "make", "updated_at": "2026-01-01T10:00:01Z" }),
            json!({ "state": "blocked", "kind": "auth", "updated_at": "2026-01-01T10:00:09Z" }),
        ]));
        assert_eq!(
            read(&output),
            vec![
                json!({ "id": "build", "state": "working", "progress": 40, "app": "make" }),
                json!({
                    "id": "review/tests",
                    "state": "blocked",
                    "kind": "permission",
                    "app": "runner",
                    "title": "Tests · ünïcode",
                    "msg": "Run the tests?",
                }),
                json!({ "id": "", "state": "blocked", "kind": "auth" }),
            ]
        );
    }

    #[test]
    fn tells_only_what_is_going_on_now() {
        let output = live_status_reports(Some(&[
            json!({ "id": "a", "state": "done", "title": "Built" }),
            json!({ "id": "b", "state": "error", "title": "Failed" }),
            json!({ "id": "c", "state": "idle" }),
            json!({ "id": "d", "state": "working" }),
            json!({ "id": "e", "state": "made-up" }),
            json!({ "id": "f" }),
        ]));
        assert_eq!(
            read(&output),
            vec![json!({ "id": "d", "state": "working" })]
        );
        assert_eq!(live_status_reports(None), "");
        assert_eq!(live_status_reports(Some(&[])), "");
    }

    #[test]
    fn writes_nothing_a_window_would_not_take_whatever_the_server_holds() {
        let long = "é".repeat(3000);
        let output = live_status_reports(Some(&[
            json!({ "id": "ok", "state": "blocked", "kind": "made-up", "app": "two words", "progress": 140, "title": long, "msg": long }),
            json!({ "id": "no good id", "state": "working" }),
            json!({ "id": "x".repeat(200), "state": "working" }),
            json!({ "id": "esc", "state": "working", "title": "a\x1b]0;b\x07c\u{9d}", "msg": "\n\n" }),
        ]));
        let records = read(&output);
        // Every report that was written is one the window reads: none is dropped as malformed.
        assert_eq!(records.len(), 2);
        let ok = &records[0];
        assert_eq!(ok["id"], "ok");
        assert!(ok.get("kind").is_none());
        assert!(ok.get("app").is_none());
        assert!(ok.get("progress").is_none());
        // Cut between characters, within what a window accepts.
        assert_eq!(ok["title"], "é".repeat(96));
        assert_eq!(ok["msg"], "é".repeat(1024));
        assert_eq!(
            records[1],
            json!({ "id": "esc", "state": "working", "title": "a ]0;b c" })
        );
        // Nothing but reports of plain characters.
        let mut rest = output.as_str();
        while let Some(body) = rest.strip_prefix("\x1b]7501;") {
            let end = body.find("\x1b\\").unwrap();
            assert!(
                body[..end]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+/=:,-".contains(&b))
            );
            rest = &body[end + 2..];
        }
        assert_eq!(rest, "");
    }
}
