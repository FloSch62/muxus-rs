//! What the SR language tests share: a network that is a closure, a minimal tar writer, a
//! window that collects what it is told, and the stand-in srpls.
//!
//! The stand-in srpls is this test binary, started again as [`fake_srpls_process`] (the way
//! `muxus-ssh` starts its stand-in ssh-agent): a real process, as the service tests check exits,
//! stderr and kills, and no binary of its own to build. libtest prints `running 1 test` to
//! stdout before the stand-in speaks; the service skips what is not a frame, as it does for
//! anything a language server prints before its first message.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use muxus_core::sr_language::{
    SrLanguageCall, SrLanguageClientMessage, SrLanguageId, SrLanguageServerMessage, SrServerState,
    SrServerStatus,
};
use muxus_session::sr_language::{
    LspCommand, SrHttp, SrHttpResponse, SrLanguageService, SrLanguageSession,
};
use serde_json::{Value, json};

// --- the network ---------------------------------------------------------------------------

/// A network that answers from a closure and remembers what was asked.
pub struct FakeHttp<F> {
    answer: F,
    pub calls: Mutex<Vec<String>>,
}

impl<F> FakeHttp<F>
where
    F: Fn(&str) -> Result<SrHttpResponse, String> + Send + Sync + 'static,
{
    pub fn new(answer: F) -> Arc<Self> {
        Arc::new(Self {
            answer,
            calls: Mutex::new(Vec::new()),
        })
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl<F> SrHttp for FakeHttp<F>
where
    F: Fn(&str) -> Result<SrHttpResponse, String> + Send + Sync + 'static,
{
    async fn get(&self, url: &str, _accept: Option<&str>) -> Result<SrHttpResponse, String> {
        self.calls.lock().unwrap().push(url.to_string());
        (self.answer)(url)
    }
}

pub fn json_response(value: Value) -> SrHttpResponse {
    SrHttpResponse::bytes(200, value.to_string())
}

// --- a minimal tar writer, so the tests do not rely on a tar program -------------------------

fn put(block: &mut [u8], at: usize, limit: usize, text: &str) {
    let bytes = &text.as_bytes()[..text.len().min(limit)];
    block[at..at + bytes.len()].copy_from_slice(bytes);
}

fn header(name: &str, kind: u8, size: usize, prefix: &str) -> Vec<u8> {
    let mut block = vec![0u8; 512];
    put(&mut block, 0, 100, name);
    put(&mut block, 100, 8, "0000644\0");
    put(&mut block, 108, 8, "0000000\0");
    put(&mut block, 116, 8, "0000000\0");
    put(&mut block, 124, 12, &format!("{size:011o}\0"));
    put(&mut block, 136, 12, "00000000000\0");
    block[148..156].fill(0x20);
    block[156] = kind;
    put(&mut block, 257, 6, "ustar\0");
    put(&mut block, 263, 2, "00");
    put(&mut block, 345, 155, prefix);
    let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
    put(&mut block, 148, 8, &format!("{sum:06o}\0 "));
    block
}

/// One entry: `kind` is tar's type flag (`b'0'` a file, `b'5'` a folder, `b'x'` a pax header…).
pub fn entry(name: &str, kind: u8, body: impl AsRef<[u8]>, prefix: &str) -> Vec<u8> {
    let body = body.as_ref();
    let mut bytes = header(name, kind, body.len(), prefix);
    bytes.extend_from_slice(body);
    bytes.resize(bytes.len() + (512 - body.len() % 512) % 512, 0);
    bytes
}

pub fn pax_record(key: &str, value: &str) -> String {
    let text = format!(" {key}={value}\n");
    let mut length = text.len() + 1;
    while length.to_string().len() + text.len() != length {
        length = length.to_string().len() + text.len();
    }
    format!("{length}{text}")
}

pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

pub fn tar_gz(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut archive = entries.concat();
    archive.extend_from_slice(&[0u8; 1024]);
    gzip(&archive)
}

/// Everything below `root`, folders with a slash, sorted.
pub fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, directory: &Path, out: &mut Vec<String>) {
        for item in std::fs::read_dir(directory).unwrap().flatten() {
            let full = item.path();
            let relative = full
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if item.file_type().unwrap().is_dir() {
                out.push(format!("{relative}/"));
                walk(root, &full, out);
            } else {
                out.push(relative);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

// --- a window --------------------------------------------------------------------------------

/// One window's session with what it was told so far (`connect` in the TypeScript tests).
pub struct Window {
    pub session: SrLanguageSession,
    pub messages: Arc<Mutex<Vec<SrLanguageServerMessage>>>,
    next_id: Mutex<u64>,
}

impl Window {
    pub fn connect(service: &SrLanguageService) -> Self {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let told = messages.clone();
        let session = service.open_session(move |message| told.lock().unwrap().push(message));
        Self {
            session,
            messages,
            next_id: Mutex::new(1),
        }
    }

    pub fn send(&self, message: Value) {
        self.session
            .handle(serde_json::from_value(message).expect("a client message"));
    }

    pub fn open(&self, doc: &str, language: SrLanguageId, text: &str) {
        self.session.handle(SrLanguageClientMessage::Open {
            doc: doc.into(),
            language,
            text: text.into(),
        });
    }

    pub fn told(&self) -> Vec<SrLanguageServerMessage> {
        self.messages.lock().unwrap().clone()
    }

    pub fn clear(&self) {
        self.messages.lock().unwrap().clear();
    }

    pub fn count(&self, matches: impl Fn(&SrLanguageServerMessage) -> bool) -> usize {
        self.told()
            .iter()
            .filter(|message| matches(message))
            .count()
    }

    /// The first message `pick` takes something from, waited for `timeout` at most.
    pub async fn wait_within<T>(
        &self,
        timeout: Duration,
        pick: impl Fn(&SrLanguageServerMessage) -> Option<T>,
    ) -> T {
        let started = Instant::now();
        loop {
            if let Some(found) = self.told().iter().find_map(&pick) {
                return found;
            }
            if started.elapsed() > timeout {
                let told = self.told();
                let last = &told[told.len().saturating_sub(5)..];
                panic!("timed out; got {}", serde_json::to_string(last).unwrap());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn wait_for<T>(&self, pick: impl Fn(&SrLanguageServerMessage) -> Option<T>) -> T {
        self.wait_within(Duration::from_secs(10), pick).await
    }

    /// The state of `language` once it is `status`.
    pub async fn server(&self, language: SrLanguageId, status: SrServerStatus) -> SrServerState {
        self.wait_for(server_state(language, status)).await
    }

    /// Ask, and wait for the answer or the error.
    pub async fn call(&self, call: SrLanguageCall) -> Result<Value, String> {
        let id = {
            let mut next = self.next_id.lock().unwrap();
            *next += 1;
            *next - 1
        };
        self.session
            .handle(SrLanguageClientMessage::Call { id, call });
        self.wait_for(|message| match message {
            SrLanguageServerMessage::Result {
                id: answered,
                result,
                error,
            } if *answered == id => Some(match error {
                Some(error) => Err(error.clone()),
                None => Ok(result.clone().unwrap_or(Value::Null)),
            }),
            _ => None,
        })
        .await
    }

    pub async fn call_json(&self, call: Value) -> Result<Value, String> {
        self.call(serde_json::from_value(call).expect("a call"))
            .await
    }
}

pub fn server_state(
    language: SrLanguageId,
    status: SrServerStatus,
) -> impl Fn(&SrLanguageServerMessage) -> Option<SrServerState> {
    move |message| match message {
        SrLanguageServerMessage::Server {
            language: of,
            state,
        } if *of == language && state.status == status => Some(state.clone()),
        _ => None,
    }
}

/// The diagnostics of a message that has at least `least` of them: its document and their JSON.
pub fn diagnostics_with(
    least: usize,
) -> impl Fn(&SrLanguageServerMessage) -> Option<(String, Value)> {
    move |message| match message {
        SrLanguageServerMessage::Diagnostics { doc, diagnostics } if diagnostics.len() >= least => {
            Some((doc.clone(), json!(diagnostics)))
        }
        _ => None,
    }
}

/// The state of a document, as JSON, when `matches` takes it.
pub fn document_state(
    matches: impl Fn(&Value) -> bool,
) -> impl Fn(&SrLanguageServerMessage) -> Option<Value> {
    move |message| match message {
        SrLanguageServerMessage::Document { state, .. } => {
            let state = json!(state);
            matches(&state).then_some(state)
        }
        _ => None,
    }
}

// --- the stand-in srpls ----------------------------------------------------------------------

const FAKE_SRPLS_VAR: &str = "MUXUS_FAKE_SRPLS";

fn fake_srpls_args() -> Vec<String> {
    let module = module_path!().split_once("::").unwrap().1;
    vec![
        "--exact".into(),
        format!("{module}::fake_srpls_process"),
        "--ignored".into(),
        "--nocapture".into(),
        "--test-threads=1".into(),
        "-q".into(),
    ]
}

/// How the stand-in srpls is started.
pub fn fake_srpls_command() -> LspCommand {
    let mut env: Vec<_> = std::env::vars_os().collect();
    env.push((FAKE_SRPLS_VAR.into(), "1".into()));
    LspCommand {
        command: std::env::current_exe().unwrap(),
        args: fake_srpls_args(),
        env: Some(env),
    }
}

/// The stand-in srpls as a program file: a script that starts it, as a downloaded srpls would
/// be started (with `--nos <language>`, which the stand-in has no use for).
#[cfg(unix)]
pub fn fake_srpls_script() -> Vec<u8> {
    let quote = |value: &str| format!("'{}'", value.replace('\'', r"'\''"));
    let exe = std::env::current_exe().unwrap();
    let args: Vec<String> = fake_srpls_args().iter().map(|arg| quote(arg)).collect();
    format!(
        "#!/bin/sh\n{FAKE_SRPLS_VAR}=1 exec {} {}\n",
        quote(exe.to_str().unwrap()),
        args.join(" ")
    )
    .into_bytes()
}

#[test]
#[ignore = "started by the SR language tests as a stand-in srpls"]
fn fake_srpls_process() {
    if std::env::var_os(FAKE_SRPLS_VAR).is_some() {
        FakeSrpls::default().run();
    }
}

/// Speaks just enough LSP over stdio for the service tests (`fixtures/fake-srpls.mjs`). A file
/// containing PANIC makes it crash the way a Go program does. Beyond the TypeScript's: a file
/// with a line `NEEDS <release>` has no models until `srpls.reloadVersion` is run for it, which
/// also asks the client to refresh its semantic tokens.
#[derive(Default)]
struct FakeSrpls {
    documents: HashMap<String, String>,
    reloaded: Vec<String>,
}

fn send(message: Value) {
    let body = message.to_string();
    let mut out = std::io::stdout().lock();
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    out.flush().unwrap();
}

fn notify(method: &str, params: Value) {
    send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
}

fn answer(id: &Value, result: Value) {
    send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

impl FakeSrpls {
    fn check(&self, uri: &str) {
        let text = self.documents.get(uri).cloned().unwrap_or_default();
        if text.contains("PANIC") {
            eprint!(
                "2026/12/13 12:00:00 INFO loading models\npanic: runtime error: index out of range [3] with length 3\n\ngoroutine 1 [running]:\n/src/yang/load.go:42\n"
            );
            std::process::exit(2);
        }
        notify(
            "srpls/formatDetected",
            json!({ "uri": uri, "format": "brace" }),
        );
        let needs = text
            .lines()
            .find_map(|line| line.strip_prefix("NEEDS "))
            .map(str::trim);
        if let Some(version) = needs
            && !self.reloaded.iter().any(|known| known == uri)
        {
            notify(
                "srpls/versionDetected",
                json!({
                    "uri": uri,
                    "version": version,
                    "platform": "",
                    "format": "brace",
                    "modelsLoaded": false,
                }),
            );
            notify(
                "srpls/modelsNotFound",
                json!({ "uri": uri, "version": version }),
            );
            notify(
                "textDocument/publishDiagnostics",
                json!({ "uri": uri, "diagnostics": [] }),
            );
            return;
        }
        notify(
            "srpls/versionDetected",
            json!({
                "uri": uri,
                "version": needs.unwrap_or("25.10.R1"),
                "platform": "",
                "format": "brace",
                "modelsLoaded": true,
            }),
        );
        let diagnostics: Vec<Value> = text
            .match_indices("bogus")
            .map(|(index, _)| {
                let before = &text[..index];
                let line = before.matches('\n').count();
                let character = index - before.rfind('\n').map_or(0, |at| at + 1);
                json!({
                    "range": {
                        "start": { "line": line, "character": character },
                        "end": { "line": line, "character": character + 5 },
                    },
                    "severity": 1,
                    "source": "srpls",
                    "message": "Unknown path element 'bogus'",
                })
            })
            .collect();
        notify(
            "textDocument/publishDiagnostics",
            json!({ "uri": uri, "diagnostics": diagnostics }),
        );
    }

    fn handle(&mut self, message: &Value) {
        // An answer to a request of its own (the refresh below) asks for nothing.
        if message.get("method").is_none() {
            return;
        }
        let id = message.get("id");
        let params = &message["params"];
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        match message["method"].as_str().unwrap_or_default() {
            "initialize" => answer(
                id.unwrap(),
                json!({
                    "capabilities": {
                        "semanticTokensProvider": {
                            "legend": { "tokenTypes": ["keyword", "property"], "tokenModifiers": [] },
                            "full": true,
                        },
                    },
                    "serverInfo": { "name": "fake-srpls" },
                }),
            ),
            "textDocument/didOpen" => {
                let uri = text(&params["textDocument"]["uri"]);
                self.documents
                    .insert(uri.clone(), text(&params["textDocument"]["text"]));
                self.check(&uri);
            }
            "textDocument/didChange" => {
                let uri = text(&params["textDocument"]["uri"]);
                self.documents
                    .insert(uri.clone(), text(&params["contentChanges"][0]["text"]));
                self.check(&uri);
            }
            "textDocument/didClose" => {
                self.documents.remove(&text(&params["textDocument"]["uri"]));
            }
            "textDocument/completion" => answer(
                id.unwrap(),
                json!({
                    "isIncomplete": false,
                    "items": [{ "label": "admin-state", "kind": 10 }, { "label": "description", "kind": 10 }],
                }),
            ),
            "workspace/executeCommand" => {
                let arguments = &params["arguments"];
                match params["command"].as_str().unwrap_or_default() {
                    "srpls.knownPlatforms" => answer(id.unwrap(), json!(["7220-IXR-D3L"])),
                    "srpls.setVersion" => {
                        let known = self.documents.get(&text(&arguments[0])).cloned();
                        answer(
                            id.unwrap(),
                            json!(format!(
                                "# version={}\n{}",
                                text(&arguments[1]),
                                known.unwrap_or_default()
                            )),
                        );
                    }
                    "srpls.reloadVersion" => {
                        let uri = text(&arguments[0]);
                        self.reloaded.push(uri.clone());
                        self.check(&uri);
                        send(json!({
                            "jsonrpc": "2.0",
                            "id": "refresh-1",
                            "method": "workspace/semanticTokens/refresh",
                        }));
                        answer(id.unwrap(), Value::Null);
                    }
                    command => answer(
                        id.unwrap(),
                        json!({ "command": command, "arguments": arguments }),
                    ),
                }
            }
            "shutdown" => answer(id.unwrap(), Value::Null),
            "exit" => std::process::exit(0),
            _ => {
                if let Some(id) = id {
                    answer(id, Value::Null);
                }
            }
        }
    }

    fn run(mut self) -> ! {
        let mut input: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let mut stdin = std::io::stdin().lock();
        loop {
            let read = stdin.read(&mut chunk).unwrap_or(0);
            if read == 0 {
                std::process::exit(0);
            }
            input.extend_from_slice(&chunk[..read]);
            loop {
                let Some(end) = input.windows(4).position(|window| window == b"\r\n\r\n") else {
                    break;
                };
                let header = String::from_utf8_lossy(&input[..end]).to_lowercase();
                let length: usize = header
                    .split("content-length:")
                    .nth(1)
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|digits| digits.parse().ok())
                    .expect("a Content-Length");
                if input.len() < end + 4 + length {
                    break;
                }
                let message: Value =
                    serde_json::from_slice(&input[end + 4..end + 4 + length]).expect("JSON");
                input.drain(..end + 4 + length);
                self.handle(&message);
            }
        }
    }
}

/// Where a test keeps what it downloads and unpacks.
pub fn scratch() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("muxus-srpls-")
        .tempdir()
        .unwrap()
}

/// A path that is gone within a few seconds.
pub async fn gone(path: &Path) {
    let started = Instant::now();
    while path.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{} is still there",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub fn exists(path: impl Into<PathBuf>) -> bool {
    path.into().exists()
}
