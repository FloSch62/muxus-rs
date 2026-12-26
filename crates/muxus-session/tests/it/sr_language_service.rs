//! Port of `tests/unit/server/sr-language-service.test.ts`: the srpls service with a stand-in
//! srpls (a real process). After its cases come those the TypeScript only has in its
//! networked test: setting up the program and the models through the socket's messages.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use muxus_core::sr_language::{
    SrDownloadWhat, SrLanguageId, SrLanguageServerMessage, SrServerState, SrServerStatus,
};
use muxus_session::sr_language::{
    SRPLS_VERSION, SrHttp, SrHttpResponse, SrLanguageService, SrLanguageServiceOptions,
};
use serde_json::json;

use crate::sr_language_support::{
    FakeHttp, Window, diagnostics_with, document_state, entry, fake_srpls_command, json_response,
    scratch, server_state, tar_gz,
};

use SrLanguageId::{Srlinux, Sros};

/// The service of a test: the stand-in srpls, a network without releases, and nothing of the
/// environment or the real home.
fn service_in(
    scratch: &Path,
    configure: impl FnOnce(&mut SrLanguageServiceOptions),
) -> SrLanguageService {
    let mut options = SrLanguageServiceOptions::new(scratch.join("data"));
    options.home = Some(scratch.to_path_buf());
    options.idle = Some(Duration::from_secs(60));
    // No network in tests: the list of releases is empty.
    options.http = Some(FakeHttp::new(|_| Ok(json_response(json!([])))));
    options.env = Some(Arc::new(|_| None));
    options.command = Some(Arc::new(|_| Some(fake_srpls_command())));
    configure(&mut options);
    SrLanguageService::new(options, tokio::runtime::Handle::current())
}

fn fake_service(scratch: &Path) -> SrLanguageService {
    service_in(scratch, |_| {})
}

fn count_states(window: &Window, language: SrLanguageId, status: SrServerStatus) -> usize {
    window.count(|message| server_state(language, status)(message).is_some())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn says_srpls_must_be_set_up_before_anything_is_downloaded() {
    let scratch = scratch();
    let http = FakeHttp::new(|_| Ok(json_response(json!([]))));
    let target = service_in(scratch.path(), |options| {
        options.command = None;
        options.http = Some(http.clone());
    });
    let window = Window::connect(&target);
    window.open("file:///r1.cfg", Sros, "configure {\n}\n");
    let missing = window.server(Sros, SrServerStatus::Missing).await;
    assert_eq!(missing.server_version, SRPLS_VERSION);
    assert!(!target.status().await.server_installed);
    assert!(http.calls().is_empty(), "{:?}", http.calls());
    assert!(!scratch.path().join("data").exists());
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starts_srpls_for_an_open_file_and_passes_on_its_checks_state_and_answers() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let window = Window::connect(&target);
    // A window is told of both languages first.
    assert_eq!(
        json!(window.told()),
        json!([
            { "op": "server", "language": "sros", "state": { "status": "stopped", "serverVersion": SRPLS_VERSION } },
            { "op": "server", "language": "srlinux", "state": { "status": "stopped", "serverVersion": SRPLS_VERSION } },
        ])
    );
    window.open("file:///r1.cfg", Sros, "configure {\n    bogus 1\n}\n");

    let running = window.server(Sros, SrServerStatus::Running).await;
    assert_eq!(
        running.token_types,
        Some(vec!["keyword".to_string(), "property".to_string()])
    );
    let (doc, diagnostics) = window.wait_for(diagnostics_with(1)).await;
    assert_eq!(doc, "file:///r1.cfg");
    assert_eq!(
        diagnostics[0],
        json!({
            "message": "Unknown path element 'bogus'",
            "severity": 1,
            "range": { "start": { "line": 1, "character": 4 }, "end": { "line": 1, "character": 9 } },
        })
    );
    let loaded = |state: &serde_json::Value| state["version"] == "25.10.R1";
    let state = window
        .wait_for(document_state(move |state| {
            loaded(state) && state["modelsLoaded"] == true
        }))
        .await;
    assert_eq!(
        state,
        json!({ "format": "brace", "version": "25.10.R1", "modelsLoaded": true, "modelsMissing": false })
    );
    // The same state twice is sent once.
    assert_eq!(
        window.count(|message| document_state(loaded)(message).is_some()),
        1
    );

    let completion = window
        .call_json(json!({ "method": "completion", "doc": "file:///r1.cfg", "position": { "line": 1, "character": 4 } }))
        .await
        .unwrap();
    let labels: Vec<&str> = completion["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["admin-state", "description"]);

    window.send(json!({ "op": "change", "doc": "file:///r1.cfg", "text": "configure {\n    bogus 1\n    bogus 2\n}\n" }));
    window.wait_for(diagnostics_with(2)).await;
    assert_eq!(
        window
            .call_json(
                json!({ "method": "setVersion", "doc": "file:///r1.cfg", "version": "25.10.R3" })
            )
            .await
            .unwrap(),
        "# version=25.10.R3\nconfigure {\n    bogus 1\n    bogus 2\n}\n"
    );
    assert_eq!(
        window
            .call_json(json!({ "method": "platforms", "language": "srlinux" }))
            .await
            .unwrap(),
        json!(["7220-IXR-D3L"])
    );
    assert_eq!(
        window
            .call_json(json!({ "method": "hover", "doc": "file:///other.cfg", "position": { "line": 0, "character": 0 } }))
            .await
            .unwrap_err(),
        "That file is not open."
    );

    let status = target.status().await;
    assert!(status.running.sros.unwrap().pid > 0);
    assert!(status.running.srlinux.unwrap().pid > 0);
    target.close().await;
}

// Not in the TypeScript tests: what each question asks srpls, seen through a srpls that answers
// a command with the command.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn asks_srpls_the_commands_of_the_editor_with_the_name_it_knows_the_file_by() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let window = Window::connect(&target);
    let text = "set / system\n";
    window.open("leaf1", Srlinux, text);
    window.server(Srlinux, SrServerStatus::Running).await;
    let uri = format!("muxus-sr://{}/1", window.session.id());

    let asked = |call: serde_json::Value| async { window.call_json(call).await.unwrap() };
    assert_eq!(
        asked(json!({ "method": "convert", "doc": "leaf1", "cursorLine": 3 })).await,
        json!({ "command": "srpls.convert", "arguments": [uri, text, 3] })
    );
    assert_eq!(
        asked(json!({ "method": "setPlatform", "doc": "leaf1", "platform": "7220-IXR-D3L" })).await,
        json!({ "command": "srpls.setPlatform", "arguments": [uri, "7220-IXR-D3L"] })
    );
    assert_eq!(
        asked(json!({ "method": "gotoPath", "doc": "leaf1", "path": "/system" })).await,
        json!({ "command": "srpls.gotoPath", "arguments": [uri, text, "/system"] })
    );
    assert_eq!(
        asked(json!({ "method": "documentPaths", "doc": "leaf1" })).await,
        json!({ "command": "srpls.documentPaths", "arguments": [uri, text] })
    );
    assert_eq!(
        asked(json!({ "method": "inventory", "doc": "leaf1" })).await,
        json!({ "command": "srpls.inventory", "arguments": [uri, text, "srlinux"] })
    );
    // What srpls has no answer for is null, not an error.
    for method in ["symbols", "folding", "semanticTokens"] {
        assert_eq!(
            asked(json!({ "method": method, "doc": "leaf1" })).await,
            json!(null)
        );
    }
    assert_eq!(
        asked(json!({ "method": "format", "doc": "leaf1", "tabSize": 4, "insertSpaces": true }))
            .await,
        json!(null)
    );
    // The releases come from the catalog and the disk, not from srpls.
    std::fs::create_dir_all(scratch.path().join(".srpls/srlinux/yang/srlinux_26.3.1")).unwrap();
    assert_eq!(
        asked(json!({ "method": "versions", "language": "srlinux" })).await,
        json!({ "available": [], "installed": ["26.3.1"] })
    );
    // A second file of the window, and the same file opened again, get names of their own.
    window.open("leaf2", Srlinux, text);
    window.open("leaf1", Srlinux, text);
    assert_eq!(
        asked(json!({ "method": "documentPaths", "doc": "leaf1" })).await["arguments"][0],
        format!("muxus-sr://{}/3", window.session.id())
    );
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stops_srpls_a_while_after_the_last_file_of_its_language_closes_and_not_while_one_is_open()
{
    let scratch = scratch();
    let target = service_in(scratch.path(), |options| {
        options.idle = Some(Duration::from_millis(150));
    });
    let first = Window::connect(&target);
    let second = Window::connect(&target);
    first.open("a", Srlinux, "set / system\n");
    second.open("b", Srlinux, "set / system\n");
    first.server(Srlinux, SrServerStatus::Running).await;

    first.send(json!({ "op": "close", "doc": "a" }));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(target.status().await.running.srlinux.is_some());

    // A window that goes away closes its files.
    first.clear();
    second.session.close();
    first.server(Srlinux, SrServerStatus::Stopped).await;
    assert!(target.status().await.running.srlinux.is_none());

    // Opening a file again starts it again.
    first.clear();
    first.open("a", Srlinux, "set / system\n");
    first.server(Srlinux, SrServerStatus::Running).await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reports_why_srpls_crashed_starts_it_again_a_few_times_then_gives_up() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let window = Window::connect(&target);
    window.open("bad", Srlinux, "PANIC\n");

    let failed = window.server(Srlinux, SrServerStatus::Failed).await;
    assert_eq!(
        failed.message.as_deref(),
        Some(
            "srpls stopped (exit code 2): panic: runtime error: index out of range [3] with length 3"
        )
    );

    // Three runs in a minute, then it stays stopped until asked. (The TypeScript waits 3.5 s
    // and counts; here the third crash is waited for, and then the time of one more restart.)
    let started = std::time::Instant::now();
    while count_states(&window, Srlinux, SrServerStatus::Failed) < 3 {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            window.told()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    assert_eq!(count_states(&window, Srlinux, SrServerStatus::Starting), 3);
    assert!(target.status().await.running.srlinux.is_none());

    window.send(json!({ "op": "change", "doc": "bad", "text": "set / system\n" }));
    window.clear();
    window.send(json!({ "op": "restart", "language": "srlinux" }));
    window.server(Srlinux, SrServerStatus::Running).await;
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restarts_a_running_srpls_when_asked() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let window = Window::connect(&target);
    window.open("r1", Sros, "configure {\n}\n");
    window.server(Sros, SrServerStatus::Running).await;
    let before = target.status().await.running.sros.unwrap().pid;

    window
        .wait_for(document_state(|state| state["modelsLoaded"] == true))
        .await;
    window.clear();
    window.send(json!({ "op": "restart", "language": "sros" }));
    window.server(Sros, SrServerStatus::Stopped).await;
    window.server(Sros, SrServerStatus::Running).await;
    // Shown as loading until the new srpls has read the models again.
    window
        .wait_for(document_state(|state| {
            state["modelsLoaded"] == true && state.get("loadingModels").is_none()
        }))
        .await;
    let loading: Vec<bool> = window
        .told()
        .iter()
        .filter_map(|message| match message {
            SrLanguageServerMessage::Document { state, .. } => {
                Some(state.loading_models == Some(true))
            }
            _ => None,
        })
        .collect();
    assert_eq!(loading, [true, false]);
    let after = target.status().await.running.sros.unwrap().pid;
    assert!(after > 0);
    assert_ne!(after, before);
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lists_the_models_on_disk_with_their_size() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let yang = scratch.path().join(".srpls").join("sros").join("yang");
    std::fs::create_dir_all(yang.join("latest_sros_25.10.R1")).unwrap();
    std::fs::create_dir_all(yang.join("latest_sros_24.7.R2")).unwrap();
    std::fs::create_dir_all(yang.join(".muxus-staging")).unwrap();
    let status = target.status().await;
    let versions = |status: &muxus_core::sr_language::SrLanguageStatus| -> Vec<String> {
        status
            .models
            .sros
            .iter()
            .map(|model| model.version.clone())
            .collect()
    };
    assert_eq!(versions(&status), ["25.10.R1", "24.7.R2"]);
    assert!(status.models.srlinux.is_empty());
    assert_eq!(
        PathBuf::from(&status.models_directory),
        scratch.path().join(".srpls")
    );
    assert_eq!(target.model_root(Sros), yang);
    assert!(target.remove_models(Sros, "24.7.R2").await.unwrap());
    assert_eq!(versions(&target.status().await), ["25.10.R1"]);
    target.close().await;
}

// --- beyond the TypeScript's cases -----------------------------------------------------------

/// A network with one SR OS release and its models.
fn network_with_models(
    models: impl Fn() -> SrHttpResponse + Send + Sync + 'static,
) -> Arc<dyn SrHttp> {
    FakeHttp::new(move |url| {
        if url.contains("/tags?") {
            return Ok(json_response(if url.contains("7x50_YangModels") {
                json!([{ "name": "sros_25.10.r3" }])
            } else {
                json!([])
            }));
        }
        Ok(models())
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offers_the_nearest_models_downloads_them_when_asked_and_checks_the_waiting_file_again() {
    let scratch = scratch();
    let archive = tar_gz(&[entry(
        "nokia-7x50_YangModels-abc/YANG/a.yang",
        b'0',
        "module a {}",
        "",
    )]);
    let target = service_in(scratch.path(), |options| {
        options.http = Some(network_with_models(move || {
            SrHttpResponse::bytes(200, archive.clone())
        }));
    });
    let window = Window::connect(&target);
    window.open("r1", Sros, "NEEDS 25.10.R4\nconfigure {\n    bogus 1\n}\n");

    // srpls has no models for the file: the nearest release Nokia published is offered.
    let missing = window
        .wait_for(document_state(|state| {
            state.get("downloadVersion").is_some()
        }))
        .await;
    assert_eq!(
        missing,
        json!({
            "format": "brace",
            "version": "25.10.R4",
            "modelsLoaded": false,
            "modelsMissing": true,
            "downloadVersion": "25.10.R3",
        })
    );
    let finding = document_state(|state| state["findingModels"] == true);
    assert!(window.count(|message| finding(message).is_some()) >= 1);
    assert!(!scratch.path().join(".srpls").exists());

    window.clear();
    window.send(json!({ "op": "setup", "language": "sros", "version": "25.10.R3" }));
    let loaded = window
        .wait_for(document_state(|state| {
            state["modelsLoaded"] == true && state.get("loadingModels").is_none()
        }))
        .await;
    assert_eq!(
        loaded,
        json!({ "format": "brace", "version": "25.10.R4", "modelsLoaded": true, "modelsMissing": false })
    );
    window.wait_for(diagnostics_with(1)).await;
    // srpls asked for the colours to be read again.
    window
        .wait_for(|message| {
            matches!(message, SrLanguageServerMessage::Refresh { language: Sros }).then_some(())
        })
        .await;
    let states = || -> Vec<SrServerState> {
        window
            .told()
            .into_iter()
            .filter_map(|message| match message {
                SrLanguageServerMessage::Server {
                    language: Sros,
                    state,
                } => Some(state),
                _ => None,
            })
            .collect()
    };
    assert!(states().iter().any(|state| {
        state.download.as_ref().is_some_and(|download| {
            download.what == SrDownloadWhat::Models
                && download.version.as_deref() == Some("25.10.R3")
        })
    }));
    let last = states().pop().unwrap();
    assert_eq!(
        (last.status, last.download, last.message),
        (SrServerStatus::Running, None, None)
    );
    // The file was shown as loading while srpls read the models.
    let loading = document_state(|state| state["loadingModels"] == true);
    assert!(window.count(|message| loading(message).is_some()) >= 1);

    let status = target.status().await;
    assert_eq!(
        json!(status.models.sros),
        json!([{ "version": "25.10.R3", "bytes": 11 }])
    );
    assert_eq!(
        window
            .call_json(json!({ "method": "versions", "language": "sros" }))
            .await
            .unwrap(),
        json!({ "available": ["25.10.R3"], "installed": ["25.10.R3"] })
    );
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn says_in_the_state_of_the_language_why_models_could_not_be_downloaded() {
    let scratch = scratch();
    let target = service_in(scratch.path(), |options| {
        options.http = Some(network_with_models(|| {
            SrHttpResponse::bytes(403, "rate limit")
        }));
    });
    let window = Window::connect(&target);
    window.open("r1", Sros, "NEEDS 25.10.R4\n");
    window.server(Sros, SrServerStatus::Running).await;
    window.send(json!({ "op": "setup", "language": "sros", "version": "25.10.R3" }));
    let told = window
        .wait_for(|message| match message {
            SrLanguageServerMessage::Server {
                language: Sros,
                state,
            } if state.message.is_some() => Some(state.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        told.message.as_deref(),
        Some("YANG models: GitHub answered 403 for the 25.10.R3 models.")
    );
    assert_eq!(told.status, SrServerStatus::Running);
    assert_eq!(told.download, None);
    // The same through the service, as the settings would ask.
    let failed = target.setup(Sros, Some("19.10.R1")).await.unwrap_err();
    assert_eq!(failed.0, "Nokia published no YANG models for 19.10.R1.");
    target.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn starts_nothing_once_it_is_closed() {
    let scratch = scratch();
    let target = fake_service(scratch.path());
    let window = Window::connect(&target);
    window.open("r1", Sros, "configure {\n}\n");
    window.server(Sros, SrServerStatus::Running).await;
    window.clear();
    target.close().await;
    window.server(Sros, SrServerStatus::Stopped).await;
    assert!(target.status().await.running.sros.is_none());

    window.clear();
    window.open("r2", Srlinux, "set / system\n");
    window.send(json!({ "op": "restart", "language": "sros" }));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(count_states(&window, Srlinux, SrServerStatus::Starting), 0);
    assert_eq!(count_states(&window, Sros, SrServerStatus::Starting), 0);
    assert_eq!(
        window
            .call_json(json!({ "method": "documentPaths", "doc": "r2" }))
            .await
            .unwrap_err(),
        "The language server is not running."
    );
}

// The downloaded program is a script that starts the stand-in srpls: not on Windows.
#[cfg(unix)]
mod updates {
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use muxus_session::sr_language::SrplsAsset;
    use muxus_session::sr_language::install::srpls_binary_path;
    use sha2::Digest as _;

    use super::*;
    use crate::sr_language_support::{fake_srpls_script, gone};

    fn asset() -> SrplsAsset {
        SrplsAsset {
            name: "srpls-linux-amd64".into(),
            url: "https://example.invalid/srpls-linux-amd64".into(),
            sha256: sha2::Sha256::digest(fake_srpls_script())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        }
    }

    fn data(scratch: &Path) -> PathBuf {
        scratch.join("data")
    }

    fn write_program(binary: &Path) {
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(binary, fake_srpls_script()).unwrap();
        std::fs::set_permissions(binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn set_up_before(scratch: &Path, version: &str) {
        write_program(&srpls_binary_path(&data(scratch), Some(&asset()), version));
    }

    /// A program that is published or not yet (GitHub answers 503).
    fn program_when(published: &Arc<AtomicBool>) -> impl Fn() -> SrHttpResponse + use<> {
        let published = published.clone();
        move || {
            if published.load(Ordering::SeqCst) {
                SrHttpResponse::bytes(200, fake_srpls_script())
            } else {
                SrHttpResponse::bytes(503, "busy")
            }
        }
    }

    /// A service that downloads its srpls from `download`, and how often it did.
    fn updating_service(
        scratch: &Path,
        download: impl Fn() -> SrHttpResponse + Send + Sync + 'static,
    ) -> (SrLanguageService, Arc<AtomicUsize>) {
        let downloads = Arc::new(AtomicUsize::new(0));
        let counted = downloads.clone();
        let url = asset().url;
        let service = service_in(scratch, |options| {
            options.command = None;
            options.asset = Some(asset());
            options.http = Some(FakeHttp::new(move |asked| {
                if asked != url {
                    return Ok(json_response(json!([])));
                }
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(download())
            }));
        });
        (service, downloads)
    }

    fn running_release(
        language: SrLanguageId,
        version: &'static str,
    ) -> impl Fn(&SrLanguageServerMessage) -> Option<SrServerState> {
        move |message| {
            server_state(language, SrServerStatus::Running)(message)
                .filter(|state| state.server_version == version)
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn downloads_the_pinned_srpls_in_place_of_the_release_set_up_before_and_removes_that_one()
    {
        let scratch = scratch();
        set_up_before(scratch.path(), "0.1.0");
        let (target, downloads) = updating_service(scratch.path(), || {
            SrHttpResponse::bytes(200, fake_srpls_script())
        });
        let window = Window::connect(&target);
        window.open("r1", Sros, "configure {\n    bogus 1\n}\n");

        let running = window.wait_for(running_release(Sros, SRPLS_VERSION)).await;
        assert_eq!(running.message, None);
        assert!(
            window.count(|message| {
                server_state(Sros, SrServerStatus::Installing)(message)
                    .is_some_and(|state| state.updating_from.as_deref() == Some("0.1.0"))
            }) >= 1
        );
        window.wait_for(diagnostics_with(1)).await;
        gone(&data(scratch.path()).join("0.1.0")).await;
        assert!(srpls_binary_path(&data(scratch.path()), Some(&asset()), SRPLS_VERSION).exists());
        assert_eq!(downloads.load(Ordering::SeqCst), 1);
        let status = target.status().await;
        assert!(status.server_installed);
        assert_eq!(status.previous_version, None);
        target.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn keeps_checking_with_the_release_before_while_the_new_one_cannot_be_downloaded_and_tries_again_on_restart()
     {
        let scratch = scratch();
        set_up_before(scratch.path(), "0.1.0");
        let published = Arc::new(AtomicBool::new(false));
        let (target, downloads) = updating_service(scratch.path(), program_when(&published));
        let window = Window::connect(&target);
        window.open("r1", Sros, "configure {\n    bogus 1\n}\n");

        let running = window.wait_for(running_release(Sros, "0.1.0")).await;
        assert_eq!(
            running.message,
            Some(format!(
                "srpls {SRPLS_VERSION} could not be downloaded, so 0.1.0 checks until it can. GitHub answered 503 for srpls-linux-amd64."
            ))
        );
        window.wait_for(diagnostics_with(1)).await;
        let status = target.status().await;
        assert!(!status.server_installed);
        assert_eq!(status.previous_version.as_deref(), Some("0.1.0"));

        // The other language does not try the download again right away.
        window.open("leaf1", Srlinux, "set / system\n");
        window.wait_for(running_release(Srlinux, "0.1.0")).await;
        assert_eq!(downloads.load(Ordering::SeqCst), 1);

        published.store(true, Ordering::SeqCst);
        window.clear();
        window.send(json!({ "op": "restart", "language": "sros" }));
        window.wait_for(running_release(Sros, SRPLS_VERSION)).await;
        // SR Linux moves to the new release before the old one is removed.
        window
            .wait_for(running_release(Srlinux, SRPLS_VERSION))
            .await;
        gone(&data(scratch.path()).join("0.1.0")).await;
        assert_eq!(downloads.load(Ordering::SeqCst), 2);
        assert!(target.status().await.server_installed);
        target.close().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn removes_releases_an_earlier_update_left_behind_once_the_pinned_one_runs() {
        let scratch = scratch();
        set_up_before(scratch.path(), "0.1.0");
        set_up_before(scratch.path(), SRPLS_VERSION);
        let (target, downloads) =
            updating_service(scratch.path(), || SrHttpResponse::bytes(500, "unused"));
        let window = Window::connect(&target);
        window.open("r1", Sros, "configure {\n}\n");
        window.wait_for(running_release(Sros, SRPLS_VERSION)).await;
        gone(&data(scratch.path()).join("0.1.0")).await;
        assert_eq!(downloads.load(Ordering::SeqCst), 0);
        target.close().await;
    }

    // Not in the TypeScript tests (its networked test does this with the real srpls): the
    // program is downloaded when a window asks, and the files that waited are checked.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn downloads_srpls_when_a_window_asks_and_checks_the_files_that_waited() {
        let scratch = scratch();
        let published = Arc::new(AtomicBool::new(false));
        let (target, downloads) = updating_service(scratch.path(), program_when(&published));
        let window = Window::connect(&target);
        let other = Window::connect(&target);
        window.open("r1", Sros, "configure {\n    bogus 1\n}\n");
        other.open("leaf1", Srlinux, "set / bogus\n");
        window.server(Sros, SrServerStatus::Missing).await;
        window.server(Srlinux, SrServerStatus::Missing).await;
        assert_eq!(downloads.load(Ordering::SeqCst), 0);

        // A download that fails says why, and the language is still to be set up.
        window.clear();
        window.send(json!({ "op": "setup", "language": "sros" }));
        window.server(Sros, SrServerStatus::Installing).await;
        let failed = window
            .wait_for(|message| {
                server_state(Sros, SrServerStatus::Missing)(message)
                    .filter(|state| state.message.is_some())
            })
            .await;
        assert_eq!(
            failed.message.as_deref(),
            Some("GitHub answered 503 for srpls-linux-amd64.")
        );

        published.store(true, Ordering::SeqCst);
        window.clear();
        other.clear();
        window.send(json!({ "op": "setup", "language": "sros" }));
        let running = window.wait_for(running_release(Sros, SRPLS_VERSION)).await;
        assert_eq!(running.message, None);
        assert_eq!(running.download, None);
        let size = fake_srpls_script().len() as u64;
        assert!(
            window.count(|message| {
                server_state(Sros, SrServerStatus::Installing)(message).is_some_and(|state| {
                    state.download.is_some_and(|download| {
                        download.what == SrDownloadWhat::Server
                            && download.version.is_none()
                            && download.received == size
                            && download.total == Some(size)
                    })
                })
            }) >= 1
        );
        assert_eq!(window.wait_for(diagnostics_with(1)).await.0, "r1");
        // The other language runs the same program: its file is checked as well.
        other.server(Srlinux, SrServerStatus::Running).await;
        assert_eq!(other.wait_for(diagnostics_with(1)).await.0, "leaf1");
        assert_eq!(downloads.load(Ordering::SeqCst), 2);
        let status = target.status().await;
        assert!(status.server_installed && status.supported);
        target.close().await;
    }

    // Not in the TypeScript tests: a srpls of one's own, named by the environment.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runs_the_srpls_the_environment_names_instead_of_a_download() {
        let scratch = scratch();
        let own = scratch.path().join("own").join("srpls");
        write_program(&own);
        let http = FakeHttp::new(|_| Ok(json_response(json!([]))));
        let named = own.to_string_lossy().into_owned();
        let target = service_in(scratch.path(), |options| {
            options.command = None;
            options.http = Some(http.clone());
            options.env = Some(Arc::new(move |name| {
                (name == "MUXUS_SRPLS_PATH").then(|| named.clone())
            }));
        });
        let window = Window::connect(&target);
        window.open("r1", Sros, "configure {\n    bogus 1\n}\n");
        window.server(Sros, SrServerStatus::Running).await;
        window.wait_for(diagnostics_with(1)).await;
        let status = target.status().await;
        assert!(status.server_installed && status.supported);
        assert!(
            http.calls().iter().all(|url| url.contains("/tags?")),
            "{:?}",
            http.calls()
        );
        target.close().await;
    }
}
