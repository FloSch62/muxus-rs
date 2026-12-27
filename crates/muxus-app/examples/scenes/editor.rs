//! The file editor alone, placed where the documentation's picture has it
//! (`remote-editor.png` of 0.18: the session's tab, 1079×750 at 334,97), against the
//! in-process SSH/SFTP server of the `sftp` scenes.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=remote-editor out.png -- \
//!     target/debug/examples/scenes editor
//! ```
//!
//! `MUXUS_SCENE`: `remote-editor` (`docker-compose.yml` in front, as the picture),
//! `preview` (the file is only being looked at: its tab is slanted, and `README.md` is kept
//! beside it), `position` (`deploy.sh` opened at line 4, column 3, as a terminal link does).
//! `sr` (a Nokia SR OS config checked by a stand-in for srpls, the SR Tree beside it),
//! `sr-menu` (the menu of its status bar item), `sr-goto` (Go to path), `sr-suggest`
//! (what srpls offers in a port, listed at the cursor) and `sr-snippet` (a snippet with
//! stops written into the port, its first stop selected).
//! `MUXUS_THEME=dark` for the dark variants; `MUXUS_EDITOR_FILE=<local file>` opens that file
//! instead. Everything lives in a scratch folder; nothing touches the real home directory.

use std::path::Path;
use std::time::Duration;

use muxus_app::features::sftp::dialogs::DialogHost;
use muxus_app::features::sftp::editor::tabs::EditorPosition;
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::{self, services};
use muxus_app::features::sr_language::connection::SrLanguageStore;
use muxus_app::features::sr_language::connection::testing::FakeLine;
use muxus_core::sr_language::{
    SrLanguageCall, SrLanguageClientMessage, SrLanguageServerMessage, SrPosition,
};
use muxus_ui::gpui_kit::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div, point, px, size,
};
use muxus_ui::theme::{ActiveTheme, Mode};
use serde_json::{Value, json};

use super::sftp::start_demo;

/// A saved SR OS config, with one value srpls does not know.
const SR_CONFIG: &str = r#"# TiMOS-B-25.10.R1 both/x86_64 Nokia 7750 SR Copyright (c) 2000-2025 Nokia.
# Configuration format version 25.10 revision 0

configure {
    card 1 {
        card-type iom-1
        mda 1 {
            mda-type me12-100gb-qsfp28
        }
    }
    port 1/1/c1 {
        admin-state enable
        connector {
            breakout c1-100g
        }
    }
    port 1/1/c1/1 {
        admin-state enable
        description "to pe2"
        ethernet {
            mode network
            mtu 9212
        }
    }
    router "Base" {
        autonomous-system 65001
        interface "system" {
            ipv4 {
                primary {
                    address 10.0.0.1
                    prefix-length 32
                }
            }
        }
        interface "to-pe2" {
            port 1/1/c1/1
            ipv4 {
                primary {
                    address 192.168.12.1
                    prefix-length 31
                }
            }
        }
        bgp {
            admin-state enabel
            group "ibgp" {
                peer-as 65001
            }
        }
    }
    service {
        vprn "red" {
            admin-state disable
            service-id 100
            customer "1"
        }
    }
}
"#;

/// The line (zero-based) of the config that starts with `text`, after its indentation.
fn sr_line(text: &str) -> i64 {
    SR_CONFIG
        .lines()
        .position(|line| line.trim_start().starts_with(text))
        .map_or(-1, |line| line as i64)
}

/// A node of the SR Tree: what `fields` say of it, and what it holds.
/// A problem srpls reports for the first `text` of the config.
fn sr_problem(text: &str, severity: u8, message: &str) -> Value {
    let (line, content) = SR_CONFIG
        .lines()
        .enumerate()
        .find(|(_, content)| content.contains(text))
        .expect("the demo config has the text");
    let start = content.find(text).unwrap_or(0);
    json!({
        "range": {"start": {"line": line, "character": start},
                  "end": {"line": line, "character": start + text.len()}},
        "severity": severity,
        "message": message,
    })
}

fn sr_node(label: &str, line: i64, fields: Value, children: Vec<Value>) -> Value {
    let mut node = json!({"label": label, "line": line});
    if let Some(fields) = fields.as_object() {
        for (key, value) in fields {
            node[key] = value.clone();
        }
    }
    if !children.is_empty() {
        node["children"] = Value::Array(children);
    }
    node
}

fn sr_inventory() -> Value {
    let breakout = sr_node(
        "1/1/c1/1",
        sr_line("port 1/1/c1/1"),
        json!({"kind": "port", "state": "up", "detail": "to pe2", "attrs": {
            "title": "Port 1/1/c1/1", "description": "to pe2", "mode": "network", "mtu": 9212}}),
        Vec::new(),
    );
    let port = sr_node(
        "1/1/c1",
        sr_line("port 1/1/c1 "),
        json!({"kind": "port", "state": "up", "detail": "c1-100g", "attrs": {
            "title": "Port 1/1/c1", "breakout": "c1-100g"}}),
        vec![breakout],
    );
    let mda = sr_node(
        "MDA 1",
        sr_line("mda 1"),
        json!({"kind": "mda", "detail": "me12-100gb-qsfp28", "attrs": {
            "title": "MDA 1/1", "mda-type": "me12-100gb-qsfp28"}}),
        vec![port],
    );
    let card = sr_node(
        "Card 1",
        sr_line("card 1"),
        json!({"kind": "card", "state": "up", "detail": "iom-1", "attrs": {
            "title": "Card 1", "card-type": "iom-1"}}),
        vec![mda],
    );
    let interface = |name: &str, address: &str| {
        sr_node(
            name,
            sr_line(&format!("interface \"{name}\"")),
            json!({"kind": "interface", "detail": address}),
            Vec::new(),
        )
    };
    let base = sr_node(
        "Base",
        sr_line("router \"Base\""),
        json!({"kind": "router"}),
        vec![
            interface("system", "10.0.0.1/32"),
            interface("to-pe2", "192.168.12.1/31"),
        ],
    );
    let vprn = sr_node(
        "vprn red",
        sr_line("vprn \"red\""),
        json!({"kind": "service", "state": "down", "detail": "100", "attrs": {
            "title": "VPRN red", "customer": "1"}}),
        Vec::new(),
    );
    Value::Array(vec![
        sr_node("Hardware", -1, Value::Null, vec![card]),
        sr_node("Routers", -1, Value::Null, vec![base]),
        sr_node("Services", -1, Value::Null, vec![vprn]),
    ])
}

/// The blocks of the config in braces: the line that opens each, the line that closes it,
/// and how deep it is.
fn sr_blocks() -> Vec<(usize, usize, usize)> {
    let mut open: Vec<usize> = Vec::new();
    let mut blocks = Vec::new();
    for (line, content) in SR_CONFIG.lines().enumerate() {
        let content = content.trim();
        if content.ends_with('{') {
            open.push(line);
        } else if content == "}"
            && let Some(start) = open.pop()
        {
            blocks.push((start, line, open.len()));
        }
    }
    blocks.sort();
    blocks
}

/// The outline of the config as srpls gives it: a block is a struct from the line that
/// opens it to the line of its closing brace, and a leaf a property with its value.
fn sr_symbols() -> Value {
    fn symbols(lines: &[&str], from: usize, to: usize) -> Vec<Value> {
        let mut found = Vec::new();
        let mut line = from;
        while line < to {
            let content = lines[line].trim();
            let range = |end: usize, width: usize| {
                json!({"start": {"line": line, "character": 0},
                       "end": {"line": end, "character": width}})
            };
            let name_range = json!({
                "start": {"line": line, "character": lines[line].len() - lines[line].trim_start().len()},
                "end": {"line": line, "character": lines[line].trim_end().len()}});
            if let Some(name) = content.strip_suffix('{') {
                let mut depth = 0;
                let mut end = line;
                for (index, inner) in lines.iter().enumerate().take(to).skip(line) {
                    let inner = inner.trim();
                    if inner.ends_with('{') {
                        depth += 1;
                    } else if inner == "}" {
                        depth -= 1;
                        if depth == 0 {
                            end = index;
                            break;
                        }
                    }
                }
                found.push(json!({
                    "name": name.trim(), "kind": 23,
                    "range": range(end, 0), "selectionRange": name_range,
                    "children": symbols(lines, line + 1, end)}));
                line = end + 1;
                continue;
            }
            if !content.is_empty() && content != "}" && !content.starts_with('#') {
                let (name, detail) = content.split_once(' ').unwrap_or((content, ""));
                found.push(json!({
                    "name": name, "detail": detail, "kind": 7,
                    "range": range(line, lines[line].len()), "selectionRange": name_range}));
            }
            line += 1;
        }
        found
    }
    let lines: Vec<&str> = SR_CONFIG.lines().collect();
    Value::Array(symbols(&lines, 0, lines.len()))
}

/// What the stand-in tells of the word at `position`, as srpls words it.
fn sr_hover(position: SrPosition) -> Value {
    let Some(line) = SR_CONFIG.lines().nth(position.line as usize) else {
        return Value::Null;
    };
    let at = (position.character as usize).min(line.len());
    let word = |c: char| c.is_alphanumeric() || c == '-';
    let start = line[..at].rfind(|c| !word(c)).map_or(0, |i| i + 1);
    let end = line[at..].find(|c| !word(c)).map_or(line.len(), |i| at + i);
    if start == end {
        return Value::Null;
    }
    let name = &line[start..end];
    json!({
        "contents": {"kind": "markdown", "value": format!(
            "**{name}** — *leaf ({name})*\n\nWhat the model of release `25.10` says of `{name}`.")},
        "range": {"start": {"line": position.line, "character": start},
                  "end": {"line": position.line, "character": end}},
    })
}

/// A snippet with stops: a name that stands twice, a choice, and the last stop.
const SR_SNIPPET: &str = "ethernet {\n\tmode ${1|access,network,hybrid|}\n\tdescription \"${2:to} ${3:pe2}\"\n\tmtu ${4:9212}\n\t# ${2} ${3}$0\n}\n";

/// The config as the stand-in was last told it.
static SR_TEXT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// What the stand-in offers at `position`, as srpls words it for a port (the answer of
/// srpls 0.1.8 there): each replaces the word before the cursor, a leaf by its name and a
/// blank, a block by a snippet in braces that carries the line's indentation.
fn sr_completion(position: SrPosition) -> Value {
    const OFFERED: [(&str, bool, &str); 23] = [
        ("access", true, "Enter the access context"),
        ("admin-state", false, "Administrative state of the port"),
        (
            "apply-groups",
            false,
            "Apply a configuration group at this level",
        ),
        (
            "apply-groups-exclude",
            false,
            "Exclude a configuration group at this level",
        ),
        ("connector", true, "Enter the connector context"),
        (
            "ddm-events",
            false,
            "Enable Digital Diagnostic Monitoring (DDM) events",
        ),
        ("description", false, "Text description"),
        (
            "dist-cpu-protection",
            true,
            "Enter the dist-cpu-protection context",
        ),
        ("dwdm", true, "Enter the dwdm context"),
        ("ethernet", true, "Enter the ethernet context"),
        ("gnss", true, "Enter the gnss context"),
        (
            "hybrid-buffer-allocation",
            true,
            "Enter the hybrid-buffer-allocation context",
        ),
        (
            "modify-buffer-allocation",
            true,
            "Enter the modify-buffer-allocation context",
        ),
        (
            "monitor-agg-egress-queue-stats",
            false,
            "Monitor aggregate queue statistics",
        ),
        ("monitor-oper-group", false, "Operational group to monitor"),
        ("network", true, "Enter the network context"),
        ("oper-group", false, "Operational group ID"),
        ("otu", true, "Enable the otu context"),
        ("port-id", false, "Port ID"),
        ("scheduler", true, "Enter the scheduler context"),
        ("sonet-sdh", true, "Enter the sonet-sdh context"),
        ("tdm", true, "Enter the tdm context"),
        ("transceiver", true, "Enter the transceiver context"),
    ];
    let text = SR_TEXT.lock().unwrap();
    let line = text.lines().nth(position.line as usize).unwrap_or("");
    let at = (position.character as usize).min(line.len());
    let word = |c: char| c.is_ascii_alphanumeric() || "_./:@*-".contains(c);
    let start = line[..at].rfind(|c| !word(c)).map_or(0, |i| i + 1);
    let indent = &line[..line.len() - line.trim_start().len()];
    let range = json!({"start": {"line": position.line, "character": start},
                       "end": {"line": position.line, "character": at}});
    Value::Array(
        OFFERED
            .iter()
            .map(|(name, block, detail)| {
                if *block {
                    json!({"label": name, "kind": 9, "detail": detail, "insertTextFormat": 2,
                           "textEdit": {"range": range, "newText":
                               format!("{name} {{\n{indent}\t$0\n{indent}}}")}})
                } else {
                    json!({"label": name, "kind": 10, "detail": detail,
                           "textEdit": {"range": range, "newText": format!("{name} ")}})
                }
            })
            .collect(),
    )
}

/// What a stand-in for srpls answers the editor: the file is checked against 25.10, one
/// value is wrong, and the tree lists what the config sets.
fn sr_answer(message: SrLanguageClientMessage) -> Vec<Value> {
    match message {
        SrLanguageClientMessage::Change { text, .. } => {
            *SR_TEXT.lock().unwrap() = text;
            Vec::new()
        }
        SrLanguageClientMessage::Open { doc, text, .. } => {
            *SR_TEXT.lock().unwrap() = text;
            vec![
                json!({"op": "server", "language": "sros",
                       "state": {"status": "running", "serverVersion": "0.1.8"}}),
                json!({"op": "document", "doc": doc, "state": {
                    "format": "brace", "version": "25.10", "loadedVersion": "25.10",
                    "modelsLoaded": true}}),
                // One of each severity: an error, a warning, an info and a hint.
                json!({"op": "diagnostics", "doc": doc, "diagnostics": [
                    sr_problem("enabel", 1, "\"enabel\" is not one of: enable, disable"),
                    sr_problem("9212", 2, "mtu 9212 is above what the breakout allows"),
                    sr_problem("\"to pe2\"", 3, "the description is not unique"),
                    sr_problem("peer-as", 4, "peer-as is the router's own autonomous system"),
                ]}),
            ]
        }
        SrLanguageClientMessage::Call { id, call } => {
            let result = match call {
                SrLanguageCall::Inventory { .. } => sr_inventory(),
                SrLanguageCall::DocumentPaths { .. } => json!([
                    {"line": sr_line("configure {"), "path": "/configure"},
                    {"line": sr_line("card 1"), "path": "/configure card 1"},
                    {"line": sr_line("port 1/1/c1 "), "path": "/configure port 1/1/c1"},
                    {"line": sr_line("port 1/1/c1/1"), "path": "/configure port 1/1/c1/1"},
                    {"line": sr_line("router \"Base\""), "path": "/configure router \"Base\""},
                    {"line": sr_line("interface \"system\""),
                     "path": "/configure router \"Base\" interface \"system\""},
                    {"line": sr_line("interface \"to-pe2\""),
                     "path": "/configure router \"Base\" interface \"to-pe2\""},
                    {"line": sr_line("bgp {"), "path": "/configure router \"Base\" bgp"},
                    {"line": sr_line("vprn \"red\""), "path": "/configure service vprn \"red\""}
                ]),
                SrLanguageCall::Hover { position, .. } => sr_hover(position),
                SrLanguageCall::Completion { position, .. } => sr_completion(position),
                SrLanguageCall::Symbols { .. } => sr_symbols(),
                // srpls ends a block on the line of its closing brace.
                SrLanguageCall::Folding { .. } => Value::Array(
                    sr_blocks()
                        .into_iter()
                        .map(|(start, end, _)| json!({"startLine": start, "endLine": end}))
                        .collect(),
                ),
                SrLanguageCall::Versions { .. } => json!({
                    "available": ["25.10.R1", "25.7.R2", "25.3.R3", "24.10.R6"],
                    "installed": ["25.10.R1"]
                }),
                _ => Value::Null,
            };
            vec![json!({"op": "result", "id": id, "result": result})]
        }
        _ => Vec::new(),
    }
}

/// The window around the editor: the picture's chrome is left blank.
struct Scene {
    workspace: Entity<RemoteEditorWorkspace>,
    dialogs: Entity<DialogHost>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        div()
            .size_full()
            .relative()
            .bg(p.sidebar)
            .child(
                div()
                    .absolute()
                    .left(px(334.))
                    .top(px(97.))
                    .w(px(1079.))
                    .h(px(750.))
                    .child(self.workspace.clone()),
            )
            .child(self.dialogs.clone())
    }
}

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let demo = start_demo(scratch.path(), false);
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_else(|_| "remote-editor".into());
    let sr = scene.starts_with("sr");
    if sr {
        std::fs::write(
            scratch.path().join("remote/home/deploy/pe1.sros.cfg"),
            SR_CONFIG,
        )
        .unwrap();
    }
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Mode::Dark,
        _ => Mode::Light,
    };
    let fullscreen = std::env::var("MUXUS_WINDOW").as_deref() == Ok("fullscreen");
    let backend = demo.backend.clone();
    let conn_id = demo.conn_id.clone();
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx: &mut App| {
            muxus_ui::init(mode, cx);
            services::init(
                backend.clone(),
                std::rc::Rc::new(|status, message, details, _| {
                    eprintln!("[{status:?}] {message} {}", details.unwrap_or_default());
                }),
                cx,
            );
            // The SR scenes are checked by a stand-in for srpls: nothing is downloaded or run.
            let line = FakeLine::default();
            if sr {
                let store = line.store(cx);
                SrLanguageStore::set_global(store, cx);
                let line = line.clone();
                cx.spawn(async move |cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        for message in line.take_sent() {
                            for answer in sr_answer(message) {
                                let answer: SrLanguageServerMessage =
                                    serde_json::from_value(answer).expect("a message of srpls");
                                line.tell(answer);
                            }
                        }
                    }
                })
                .detach();
            }
            let bounds = Bounds::centered(None, size(px(1420.), px(880.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Muxus".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(18.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("muxus".into()),
                ..Default::default()
            };
            let conn_id = conn_id.clone();
            let scene = scene.clone();
            let opening = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                let dialogs = cx.new(|_| DialogHost::new());
                sftp::local_open::install_dialog_host(dialogs.clone(), cx);
                let named = std::env::var("MUXUS_EDITOR_FILE").ok().and_then(|file| {
                    Some(Path::new(&file).file_name()?.to_string_lossy().into_owned())
                });
                let file = |name: &str| format!("/home/deploy/{name}");
                let mut options = RemoteEditorOptions::new(
                    "tab-web-01",
                    EditorSource::Sftp(Some(conn_id.clone())),
                );
                options.active = true;
                options.terminal_entry = true;
                match scene.as_str() {
                    "preview" => {
                        options.paths = vec![file("README.md"), file("docker-compose.yml")];
                        options.active_path = Some(file("docker-compose.yml"));
                        options.preview_path = Some(file("docker-compose.yml"));
                    }
                    "position" => {
                        options.paths = vec![file("deploy.sh")];
                        options.active_path = Some(file("deploy.sh"));
                        options.position = Some(EditorPosition {
                            line_number: 4,
                            column: 3,
                        });
                    }
                    "sr" | "sr-menu" | "sr-goto" | "sr-suggest" | "sr-snippet" => {
                        options.paths = vec![file("pe1.sros.cfg")];
                        options.active_path = Some(file("pe1.sros.cfg"));
                    }
                    _ => {
                        let name = named.unwrap_or_else(|| "docker-compose.yml".into());
                        options.paths = vec![file(&name)];
                        options.active_path = Some(file(&name));
                    }
                }
                let workspace = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
                // The tab around the editor: it lists the files the editor closed or opened.
                window
                    .subscribe(&workspace, cx, |workspace, event, window, cx| {
                        if let RemoteEditorEvent::Open(path) = event {
                            let path = path.clone();
                            workspace.update(cx, |workspace, cx| workspace.open(path, window, cx));
                        }
                    })
                    .detach();
                if sr {
                    // Once the file is checked: the tree, the menu or the dialog of the scene.
                    let (watched, scene) = (workspace.downgrade(), scene.clone());
                    window
                        .spawn(cx, async move |cx| {
                            for _ in 0..200 {
                                cx.background_executor()
                                    .timer(Duration::from_millis(50))
                                    .await;
                                let checked = watched.update(cx, |workspace, cx| {
                                    workspace.sr_summary(cx).as_deref() == Some("SR OS 25.10")
                                });
                                if checked.unwrap_or(true) {
                                    break;
                                }
                            }
                            let _ = watched.update_in(cx, |workspace, window, cx| {
                                match scene.as_str() {
                                    "sr-menu" => workspace.show_sr_menu(cx),
                                    "sr-goto" => workspace.open_sr_goto_path(window, cx),
                                    "sr-suggest" => {
                                        let at = SR_CONFIG.find("connector {").unwrap_or(0);
                                        workspace.suggest_at(at, window, cx);
                                    }
                                    "sr-snippet" => {
                                        let at = SR_CONFIG.find("connector {").unwrap_or(0);
                                        workspace.place_cursor(at, window, cx);
                                        workspace.insert_snippet(SR_SNIPPET, window, cx);
                                    }
                                    _ => workspace.show_sr_tree(true, cx),
                                }
                            });
                        })
                        .detach();
                }
                cx.new(|_| Scene { workspace, dialogs })
            });
            muxus_ui::widgets::window_frame::open_or_quit(opening, cx);
        });
    drop(demo);
}
