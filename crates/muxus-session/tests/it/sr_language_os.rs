//! Port of `tests/unit/server/sr-language.os.test.ts`: sets up config checking for real on
//! this system. The pinned srpls build and Nokia's YANG models come from GitHub, are unpacked
//! into a scratch home folder and check configs written with Windows line endings.
//!
//! Opt-in because it needs the network:
//!
//! ```text
//! MUXUS_SRPLS_SMOKE=1 cargo test -p muxus-session --test it sr_language_os -- --ignored
//! ```
//!
//! The TypeScript's four cases share one service and run in order; here they are one test.
//! `MUXUS_SRPLS_SMOKE_DIR` names a folder to use instead of a temporary one (srpls and the
//! lists of releases stay in it for the next run), and `MUXUS_SRPLS_SMOKE_OUT` a folder that
//! receives what srpls answered, one JSON file per question.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use muxus_core::sr_language::{
    SrLanguageCall, SrLanguageClientMessage, SrLanguageId, SrLanguageServerMessage, SrPosition,
    SrServerStatus,
};
use muxus_session::sr_language::install::pinned_srpls_binary_path;
use muxus_session::sr_language::models::remove_models;
use muxus_session::sr_language::{LspCommand, LspProcess, srpls_asset};
use muxus_session::{Backend, SrLanguageSessionHandle};
use serde_json::{Value, json};

use crate::support;

struct Config {
    language: SrLanguageId,
    version: &'static str,
    lines: &'static [&'static str],
    bogus_line: u32,
    complete_at: SrPosition,
    /// On `admin-state`.
    hover_at: SrPosition,
    /// A file with letters outside ASCII, to see how srpls counts columns.
    probe: &'static [&'static str],
}

const CONFIGS: [Config; 2] = [
    Config {
        language: SrLanguageId::Sros,
        version: "25.10.R1",
        lines: &[
            "# TiMOS-B-25.10.R1 both/x86_64 Nokia 7750 SR Copyright (c) 2000-2025 Nokia.",
            "configure {",
            "    port 1/1/c1 {",
            "        admin-state enable",
            "        bogus-leaf 5",
            "        ",
            "    }",
            "}",
            "",
        ],
        bogus_line: 4,
        complete_at: SrPosition {
            line: 5,
            character: 8,
        },
        hover_at: SrPosition {
            line: 3,
            character: 10,
        },
        probe: &[
            "# TiMOS-B-25.10.R1 both/x86_64 Nokia 7750 SR Copyright (c) 2000-2025 Nokia.",
            "configure {",
            "    port 1/1/c1 {",
            "        description \"ü😀 uplink\"",
            "        admin-state \"ü😀\" enable",
            "    }",
            "}",
            "",
        ],
    },
    Config {
        language: SrLanguageId::Srlinux,
        version: "26.3.1",
        lines: &[
            "# version=26.3.1",
            "interface ethernet-1/1 {",
            "    admin-state enable",
            "    bogus-leaf 5",
            "    ",
            "}",
            "",
        ],
        bogus_line: 3,
        complete_at: SrPosition {
            line: 4,
            character: 4,
        },
        hover_at: SrPosition {
            line: 2,
            character: 6,
        },
        probe: &[
            "# version=26.3.1",
            "interface ethernet-1/1 {",
            "    description \"ü😀 uplink\"",
            "    admin-state \"ü😀\" enable",
            "}",
            "",
        ],
    },
];

/// A window's socket with everything it was told so far.
struct Seen {
    handle: SrLanguageSessionHandle,
    messages: Arc<Mutex<Vec<SrLanguageServerMessage>>>,
    next_id: AtomicU64,
}

impl Seen {
    fn new(handle: SrLanguageSessionHandle) -> Self {
        let messages = Arc::new(Mutex::new(Vec::new()));
        let told = messages.clone();
        let events = handle.events().clone();
        tokio::spawn(async move {
            while let Ok(message) = events.recv().await {
                told.lock().unwrap().push(message);
            }
        });
        Self {
            handle,
            messages,
            next_id: AtomicU64::new(1),
        }
    }

    fn told(&self) -> Vec<SrLanguageServerMessage> {
        self.messages.lock().unwrap().clone()
    }

    fn clear(&self) {
        self.messages.lock().unwrap().clear();
    }

    async fn wait_within<T>(
        &self,
        what: &str,
        timeout: Duration,
        pick: impl Fn(&SrLanguageServerMessage) -> Option<T>,
    ) -> T {
        let started = Instant::now();
        loop {
            let told = self.told();
            if let Some(found) = told.iter().find_map(&pick) {
                return found;
            }
            let failed = told.iter().find(|message| {
                matches!(message, SrLanguageServerMessage::Server { state, .. }
                    if state.status == SrServerStatus::Failed)
            });
            if let Some(failed) = failed {
                panic!("srpls failed: {}", json!(failed));
            }
            if started.elapsed() > timeout {
                let last = &told[told.len().saturating_sub(5)..];
                panic!("timed out waiting for {what}; got {}", json!(last));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_for<T>(
        &self,
        what: &str,
        pick: impl Fn(&SrLanguageServerMessage) -> Option<T>,
    ) -> T {
        self.wait_within(what, Duration::from_secs(240), pick).await
    }

    async fn server(&self, language: SrLanguageId, status: SrServerStatus) {
        self.wait_for("server", |message| match message {
            SrLanguageServerMessage::Server {
                language: of,
                state,
            } if *of == language && state.status == status => Some(()),
            _ => None,
        })
        .await;
    }

    async fn call(&self, call: SrLanguageCall) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        self.handle.send(SrLanguageClientMessage::Call { id, call });
        self.wait_for("result", |message| match message {
            SrLanguageServerMessage::Result {
                id: of,
                result,
                error,
            } if *of == id => Some(match error {
                Some(error) => Err(error.clone()),
                None => Ok(result.clone().unwrap_or(Value::Null)),
            }),
            _ => None,
        })
        .await
    }
}

/// What srpls answered, kept for whoever builds on it.
struct Record(Option<PathBuf>);

impl Record {
    fn save(&self, name: &str, value: &Value) {
        if let Some(directory) = &self.0 {
            std::fs::create_dir_all(directory).unwrap();
            let text = serde_json::to_string_pretty(value).unwrap();
            std::fs::write(directory.join(format!("{name}.json")), text).unwrap();
        }
    }

    /// Ask, and keep the question with its answer or its error.
    async fn ask(&self, seen: &Seen, name: &str, call: Value) -> Value {
        let answer = seen
            .call(serde_json::from_value(call.clone()).expect("a call"))
            .await;
        let result = answer.clone().unwrap_or(Value::Null);
        self.save(
            name,
            &match answer {
                Ok(result) => json!({ "call": call, "result": result }),
                Err(error) => json!({ "call": call, "error": error }),
            },
        );
        result
    }
}

/// Every question of the editor, asked once about `doc`.
async fn record_answers(record: &Record, seen: &Seen, config: &Config, doc: &str) {
    let language = config.language.as_str();
    let name = |what: &str| format!("{language}-{what}");
    let ask = |what: &'static str, call: Value| {
        let name = name(what);
        async move { record.ask(seen, &name, call).await }
    };
    ask(
        "hover",
        json!({ "method": "hover", "doc": doc, "position": config.hover_at }),
    )
    .await;
    ask("symbols", json!({ "method": "symbols", "doc": doc })).await;
    ask("folding", json!({ "method": "folding", "doc": doc })).await;
    ask(
        "semanticTokens",
        json!({ "method": "semanticTokens", "doc": doc }),
    )
    .await;
    let paths = ask(
        "documentPaths",
        json!({ "method": "documentPaths", "doc": doc }),
    )
    .await;
    let first_path = paths.as_array().and_then(|paths| {
        paths.iter().find_map(|path| {
            path.as_str()
                .or_else(|| path.get("path").and_then(Value::as_str))
                .map(str::to_string)
        })
    });
    ask(
        "gotoPath",
        json!({ "method": "gotoPath", "doc": doc, "path": first_path.unwrap_or_else(|| "/".into()) }),
    )
    .await;
    ask("inventory", json!({ "method": "inventory", "doc": doc })).await;
    let platforms = ask(
        "platforms",
        json!({ "method": "platforms", "language": language }),
    )
    .await;
    ask(
        "versions",
        json!({ "method": "versions", "language": language }),
    )
    .await;
    ask(
        "convert",
        json!({ "method": "convert", "doc": doc, "cursorLine": config.hover_at.line }),
    )
    .await;
    ask(
        "format",
        json!({ "method": "format", "doc": doc, "tabSize": 2, "insertSpaces": true }),
    )
    .await;
    let platform = platforms
        .as_array()
        .and_then(|platforms| platforms.first())
        .and_then(Value::as_str)
        .unwrap_or("7220-IXR-D3L")
        .to_string();
    ask(
        "setPlatform",
        json!({ "method": "setPlatform", "doc": doc, "platform": platform }),
    )
    .await;
    ask(
        "setVersion",
        json!({ "method": "setVersion", "doc": doc, "version": config.version }),
    )
    .await;
}

/// What srpls says of itself when it starts, asked of the program directly.
async fn record_capabilities(record: &Record, backend_data: &Path, home: &Path) {
    let mut env: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| name != "HOME" && name != "USERPROFILE")
        .collect();
    env.push(("HOME".into(), home.into()));
    env.push(("USERPROFILE".into(), home.into()));
    let srpls = LspProcess::spawn(
        &tokio::runtime::Handle::current(),
        &LspCommand {
            command: pinned_srpls_binary_path(&backend_data.join("srpls")),
            args: vec!["--nos".into(), "srlinux".into()],
            env: Some(env),
        },
        Box::new(|_, _| {}),
        Box::new(|_, _, _| {}),
    );
    let answer = srpls
        .request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "clientInfo": { "name": "Muxus" },
                "rootUri": null,
                "capabilities": {
                    "textDocument": {
                        "completion": { "completionItem": { "snippetSupport": true } },
                        "hover": { "contentFormat": ["markdown", "plaintext"] },
                    },
                },
            }),
            Duration::from_secs(20),
        )
        .await;
    record.save(
        "initialize",
        &match answer {
            Ok(result) => json!({ "result": result }),
            Err(error) => json!({ "error": error.0 }),
        },
    );
    srpls.stop(Duration::from_secs(1)).await;
}

fn pid(
    backend_status: &muxus_core::sr_language::SrLanguageStatus,
    language: SrLanguageId,
) -> Option<u32> {
    backend_status
        .running
        .get(language)
        .as_ref()
        .map(|running| running.pid)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the network: MUXUS_SRPLS_SMOKE=1 and --ignored"]
async fn sr_config_checking_on_this_system() {
    if std::env::var("MUXUS_SRPLS_SMOKE").as_deref() != Ok("1") {
        return;
    }
    // has a pinned srpls build for this system
    assert!(srpls_asset().is_some());

    let temporary;
    let directory = match std::env::var_os("MUXUS_SRPLS_SMOKE_DIR") {
        Some(kept) => PathBuf::from(kept),
        None => {
            temporary = tempfile::tempdir().unwrap();
            temporary.path().to_path_buf()
        }
    };
    let record = Record(std::env::var_os("MUXUS_SRPLS_SMOKE_OUT").map(PathBuf::from));
    let mut options = support::options(&directory);
    options.sr_language = Some(Arc::new(|service| {
        service.idle = Some(Duration::from_secs(600));
    }));
    let backend = Backend::start(options).await.expect("the backend starts");
    let (home, data) = (directory.join("home"), directory.join("data"));
    let seen = Seen::new(backend.open_sr_language_session());
    let status = || async { backend.sr_language_status().await.unwrap() };

    // downloads what $language needs and checks a config with it
    for config in &CONFIGS {
        let language = config.language;
        let doc = format!("smoke-{language}");
        seen.clear();
        seen.handle.send(SrLanguageClientMessage::Open {
            doc: doc.clone(),
            language,
            text: config.lines.join("\r\n"),
        });
        if status().await.server_installed {
            seen.server(language, SrServerStatus::Running).await;
        } else {
            seen.server(language, SrServerStatus::Missing).await;
            seen.handle.send(SrLanguageClientMessage::Setup {
                language,
                version: None,
            });
        }

        // What the status bar's Set up does next: the models the file asks for.
        let missing = seen
            .wait_for("document", |message| match message {
                SrLanguageServerMessage::Document { doc: of, state }
                    if *of == doc && state.download_version.is_some() =>
                {
                    Some(state.clone())
                }
                _ => None,
            })
            .await;
        assert_eq!(missing.version.as_deref(), Some(config.version));
        assert_eq!(missing.models_missing, Some(true));
        assert_eq!(missing.download_version.as_deref(), Some(config.version));
        seen.handle.send(SrLanguageClientMessage::Setup {
            language,
            version: Some(config.version.into()),
        });

        seen.wait_for("document", |message| match message {
            SrLanguageServerMessage::Document { doc: of, state }
                if *of == doc
                    && state.models_loaded == Some(true)
                    && state.loading_models != Some(true) =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
        let diagnostics = seen
            .wait_for("diagnostics", |message| match message {
                SrLanguageServerMessage::Diagnostics {
                    doc: of,
                    diagnostics,
                } if *of == doc && !diagnostics.is_empty() => Some(diagnostics.clone()),
                _ => None,
            })
            .await;
        let bogus = diagnostics
            .iter()
            .find(|diagnostic| diagnostic.message.contains("bogus-leaf"))
            .expect("a diagnostic for bogus-leaf");
        assert_eq!(bogus.range.start.line, config.bogus_line);

        let completion = record
            .ask(
                &seen,
                &format!("{language}-completion"),
                json!({ "method": "completion", "doc": doc, "position": config.complete_at }),
            )
            .await;
        let items = completion
            .as_array()
            .or_else(|| completion["items"].as_array())
            .expect("completion items");
        assert!(
            items.iter().any(|item| item["label"] == "description"),
            "{completion}"
        );

        let told = status().await;
        let models = told.models.get(language);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].version, config.version);
        assert!(models[0].bytes > 1024 * 1024, "{}", models[0].bytes);
        let memory = told
            .running
            .get(language)
            .as_ref()
            .and_then(|running| running.memory_bytes)
            .expect("the memory of srpls");
        assert!(memory > 20 * 1024 * 1024, "{memory}");

        // Beyond the TypeScript: every other question once, and a file that shows how srpls
        // counts columns. What it answers is only kept, not judged.
        record_answers(&record, &seen, config, &doc).await;
        let probe = format!("probe-{language}");
        seen.handle.send(SrLanguageClientMessage::Open {
            doc: probe.clone(),
            language,
            text: config.probe.join("\n"),
        });
        seen.wait_for("diagnostics of the probe", |message| match message {
            SrLanguageServerMessage::Diagnostics { doc: of, .. } if *of == probe => Some(()),
            _ => None,
        })
        .await;
        record
            .ask(
                &seen,
                &format!("{language}-probe-semanticTokens"),
                json!({ "method": "semanticTokens", "doc": probe }),
            )
            .await;
        record
            .ask(
                &seen,
                &format!("{language}-probe-symbols"),
                json!({ "method": "symbols", "doc": probe }),
            )
            .await;
        seen.handle
            .send(SrLanguageClientMessage::Close { doc: probe.clone() });
        let messages: Vec<_> = seen
            .told()
            .into_iter()
            .filter(|message| !matches!(message, SrLanguageServerMessage::Result { .. }))
            .collect();
        record.save(
            &format!("{language}-messages"),
            &json!({ "text": config.lines.join("\r\n"), "probe": config.probe.join("\n"), "messages": messages }),
        );
    }
    record_capabilities(&record, &data, &home).await;

    // starts srpls again on Restart and checks the open configs again
    let before = pid(&status().await, SrLanguageId::Sros);
    seen.clear();
    seen.handle.send(SrLanguageClientMessage::Restart {
        language: SrLanguageId::Sros,
    });
    seen.server(SrLanguageId::Sros, SrServerStatus::Running)
        .await;
    seen.wait_for("diagnostics", |message| match message {
        SrLanguageServerMessage::Diagnostics { doc, diagnostics }
            if doc == "smoke-sros" && !diagnostics.is_empty() =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    let after = pid(&status().await, SrLanguageId::Sros);
    assert!(after.is_some());
    assert_ne!(after, before);

    // removes models from the settings, also those srpls has loaded
    assert!(status().await.running.srlinux.is_some());
    backend
        .sr_language_remove_models("srlinux", "26.3.1")
        .await
        .unwrap();
    backend.shutdown().await;
    assert!(
        remove_models(SrLanguageId::Sros, "25.10.R1", Some(&home))
            .await
            .unwrap()
    );
    for language in SrLanguageId::ALL {
        let left =
            muxus_session::sr_language::models::installed_versions(language, Some(&home)).await;
        assert!(left.is_empty(), "{left:?}");
    }
}
