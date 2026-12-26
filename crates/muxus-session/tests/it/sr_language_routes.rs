//! Port of `tests/unit/server/sr-language-routes.test.ts` against the Backend methods, and the
//! window's socket (`server/src/ws/sr-language-socket.ts`) as [`SrLanguageSessionHandle`].
//!
//! The TypeScript's check that the route asks for the token has nothing to check here: the
//! native app calls the backend in its own process, with no HTTP in between.

use std::sync::Arc;
use std::time::Duration;

use muxus_core::sr_language::{
    SR_TEXT_MAX, SrLanguageCall, SrLanguageClientMessage, SrLanguageId, SrLanguageServerMessage,
    SrPosition, SrServerStatus,
};
use muxus_session::SrLanguageSessionHandle;
use muxus_session::sr_language::SRPLS_VERSION;
use serde_json::json;

use crate::sr_language_support::{FakeHttp, fake_srpls_command, json_response};
use crate::support::{self, Sandbox};

#[tokio::test]
async fn lists_the_models_on_this_computer_and_removes_one_release() {
    let sandbox = support::start().await;
    let home = sandbox.home();
    let release = home
        .join(".srpls")
        .join("srlinux")
        .join("yang")
        .join("srlinux_26.3.1");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(release.join("a.yang"), "module a {}").unwrap();

    let listed = sandbox.backend.sr_language_status().await.unwrap();
    let listed = json!(listed);
    assert_eq!(listed["serverVersion"], SRPLS_VERSION);
    assert_eq!(listed["serverInstalled"], false);
    assert_eq!(
        listed["modelsDirectory"],
        home.join(".srpls").to_string_lossy().as_ref()
    );
    assert_eq!(
        listed["models"],
        json!({ "sros": [], "srlinux": [{ "version": "26.3.1", "bytes": 11 }] })
    );
    assert_eq!(listed["running"], json!({ "sros": null, "srlinux": null }));

    sandbox
        .backend
        .sr_language_remove_models("srlinux", "26.3.1")
        .await
        .unwrap();
    assert!(!release.exists());
    let again = sandbox
        .backend
        .sr_language_remove_models("srlinux", "26.3.1")
        .await
        .unwrap_err();
    assert_eq!(
        (again.status, again.message.as_str()),
        (404, "no such models")
    );
    sandbox.stop().await;
}

#[tokio::test]
async fn refuses_anything_but_a_release() {
    let sandbox = support::start().await;
    for (language, version) in [
        ("srlinux", "../../etc"),
        ("srlinux", "26.3.1/.."),
        ("junos", "26.3.1"),
        ("srlinux", ""),
        ("srlinux", "26"),
        ("srlinux", "26.3.1\n"),
        ("SROS", "25.10.R1"),
    ] {
        let refused = sandbox
            .backend
            .sr_language_remove_models(language, version)
            .await
            .unwrap_err();
        assert_eq!(
            (refused.status, refused.message.as_str()),
            (400, "invalid release"),
            "{language} {version:?}"
        );
    }
    // The releases the route takes: with and without the R, in either case.
    for version in ["25.10.R1", "25.10.r1", "26.3.1", "25.10"] {
        let none = sandbox
            .backend
            .sr_language_remove_models("sros", version)
            .await
            .unwrap_err();
        assert_eq!(none.status, 404, "{version}");
    }
    sandbox.stop().await;
}

// --- the window's socket ---------------------------------------------------------------------

/// A backend whose SR language service runs the stand-in srpls, with no network.
async fn sandbox_with_fake_srpls(idle: Duration) -> Sandbox {
    support::start_with(|options| {
        options.sr_language = Some(Arc::new(move |service| {
            service.command = Some(Arc::new(|_| Some(fake_srpls_command())));
            service.http = Some(FakeHttp::new(|_| Ok(json_response(json!([])))));
            service.idle = Some(idle);
        }));
    })
    .await
}

async fn next(handle: &SrLanguageSessionHandle) -> SrLanguageServerMessage {
    tokio::time::timeout(Duration::from_secs(10), handle.next_event())
        .await
        .expect("a message in time")
        .expect("the session is still open")
}

/// Messages until `pick` takes something from one.
async fn until<T>(
    handle: &SrLanguageSessionHandle,
    pick: impl Fn(&SrLanguageServerMessage) -> Option<T>,
) -> T {
    loop {
        if let Some(found) = pick(&next(handle).await) {
            return found;
        }
    }
}

fn server(
    language: SrLanguageId,
    status: SrServerStatus,
) -> impl Fn(&SrLanguageServerMessage) -> Option<()> {
    move |message| match message {
        SrLanguageServerMessage::Server {
            language: of,
            state,
        } if *of == language && state.status == status => Some(()),
        _ => None,
    }
}

fn answer(
    id: u64,
) -> impl Fn(&SrLanguageServerMessage) -> Option<Result<serde_json::Value, String>> {
    move |message| match message {
        SrLanguageServerMessage::Result {
            id: of,
            result,
            error,
        } if *of == id => Some(match error {
            Some(error) => Err(error.clone()),
            None => Ok(result.clone().unwrap_or_default()),
        }),
        _ => None,
    }
}

#[tokio::test]
async fn a_window_opens_a_file_through_the_backend_and_gets_checks_and_answers() {
    let sandbox = sandbox_with_fake_srpls(Duration::from_secs(60)).await;
    let handle = sandbox.backend.open_sr_language_session();
    // The state of both languages comes first, as on the socket.
    assert_eq!(
        json!([next(&handle).await, next(&handle).await]),
        json!([
            { "op": "server", "language": "sros", "state": { "status": "stopped", "serverVersion": SRPLS_VERSION } },
            { "op": "server", "language": "srlinux", "state": { "status": "stopped", "serverVersion": SRPLS_VERSION } },
        ])
    );

    let doc = "sftp://r1/config.cfg";
    handle.send(SrLanguageClientMessage::Open {
        doc: doc.into(),
        language: SrLanguageId::Sros,
        text: "configure {\n    bogus 1\n}\n".into(),
    });
    until(&handle, server(SrLanguageId::Sros, SrServerStatus::Running)).await;
    let diagnostics = until(&handle, |message| match message {
        SrLanguageServerMessage::Diagnostics { doc, diagnostics } if !diagnostics.is_empty() => {
            Some((doc.clone(), diagnostics.clone()))
        }
        _ => None,
    })
    .await;
    assert_eq!(diagnostics.0, doc);
    assert_eq!(
        diagnostics.1[0].range.start,
        SrPosition {
            line: 1,
            character: 4
        }
    );

    handle.send(SrLanguageClientMessage::Call {
        id: 7,
        call: SrLanguageCall::Completion {
            doc: doc.into(),
            position: SrPosition {
                line: 1,
                character: 4,
            },
        },
    });
    let completion = until(&handle, answer(7)).await.unwrap();
    assert_eq!(completion["items"][0]["label"], "admin-state");

    // What the socket's schema refuses is dropped: no answer, and the socket stays open.
    handle.send(SrLanguageClientMessage::Call {
        id: 8,
        call: SrLanguageCall::Hover {
            doc: String::new(),
            position: SrPosition {
                line: 0,
                character: 0,
            },
        },
    });
    handle.send(SrLanguageClientMessage::Call {
        id: 9,
        call: SrLanguageCall::Hover {
            doc: doc.into(),
            position: SrPosition {
                line: 10_000_001,
                character: 0,
            },
        },
    });
    handle.send(SrLanguageClientMessage::Change {
        doc: doc.into(),
        text: "x".repeat(SR_TEXT_MAX + 1),
    });
    handle.send(SrLanguageClientMessage::Call {
        id: 10,
        call: SrLanguageCall::SetVersion {
            doc: doc.into(),
            version: "25.10.R3".into(),
        },
    });
    let mut answered = Vec::new();
    let text = loop {
        if let SrLanguageServerMessage::Result { id, result, .. } = next(&handle).await {
            answered.push(id);
            if id == 10 {
                break result.unwrap();
            }
        }
    };
    assert_eq!(answered, [10]);
    // The text that was too large never replaced the file's.
    assert_eq!(text, "# version=25.10.R3\nconfigure {\n    bogus 1\n}\n");

    let status = sandbox.backend.sr_language_status().await.unwrap();
    assert!(status.running.sros.is_some_and(|running| running.pid > 0));
    assert!(status.running.srlinux.is_none());
    assert!(status.server_installed);

    // Shutting the backend down stops srpls; a socket opened afterwards is closed at once.
    sandbox.backend.shutdown().await;
    until(&handle, server(SrLanguageId::Sros, SrServerStatus::Stopped)).await;
    let late = sandbox.backend.open_sr_language_session();
    late.send(SrLanguageClientMessage::Restart {
        language: SrLanguageId::Sros,
    });
    let closed = tokio::time::timeout(Duration::from_secs(5), late.next_event()).await;
    assert_eq!(closed.unwrap(), None);
}

#[tokio::test]
async fn a_window_that_goes_away_closes_its_files_and_srpls_stops_when_idle() {
    let sandbox = sandbox_with_fake_srpls(Duration::from_millis(150)).await;
    let staying = sandbox.backend.open_sr_language_session();
    let leaving = sandbox.backend.open_sr_language_session();
    // The UI sends from a thread that is not the backend's.
    let leaving = std::thread::spawn(move || {
        leaving.send(SrLanguageClientMessage::Open {
            doc: "a".into(),
            language: SrLanguageId::Srlinux,
            text: "set / system\n".into(),
        });
        leaving
    })
    .join()
    .unwrap();
    until(
        &staying,
        server(SrLanguageId::Srlinux, SrServerStatus::Running),
    )
    .await;
    let status = sandbox.backend.sr_language_status().await.unwrap();
    assert!(status.running.srlinux.is_some());

    let events = leaving.events().clone();
    drop(leaving);
    until(
        &staying,
        server(SrLanguageId::Srlinux, SrServerStatus::Stopped),
    )
    .await;
    let status = sandbox.backend.sr_language_status().await.unwrap();
    assert!(status.running.srlinux.is_none());
    // The channel of the window that left ends once it is read out.
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while events.recv().await.is_ok() {}
    })
    .await;
    assert!(ended.is_ok());
    sandbox.stop().await;
}

// The service of a backend keeps srpls in the folder "srpls" beside the database and the models
// under the backend's home.
#[cfg(unix)]
#[tokio::test]
async fn the_backend_keeps_srpls_beside_the_database_and_the_models_under_its_home() {
    use muxus_session::sr_language::{SrHttpResponse, SrplsAsset};
    use sha2::Digest as _;

    use crate::sr_language_support::{entry, fake_srpls_script, tar_gz};

    let asset = SrplsAsset {
        name: "srpls-linux-amd64".into(),
        url: "https://example.invalid/srpls-linux-amd64".into(),
        sha256: sha2::Sha256::digest(fake_srpls_script())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    };
    let archive = tar_gz(&[entry("top/a.yang", b'0', "module a {}", "")]);
    let sandbox = support::start_with(move |options| {
        options.sr_language = Some(Arc::new(move |service| {
            service.asset = Some(asset.clone());
            let url = asset.url.clone();
            let archive = archive.clone();
            service.http = Some(FakeHttp::new(move |asked| {
                Ok(if asked == url {
                    SrHttpResponse::bytes(200, fake_srpls_script())
                } else if asked.contains("/tags?") {
                    json_response(json!([{ "name": "v26.3.1" }]))
                } else {
                    SrHttpResponse::bytes(200, archive.clone())
                })
            }));
        }));
    })
    .await;
    let language = SrLanguageId::Srlinux;
    let handle = sandbox.backend.open_sr_language_session();
    handle.send(SrLanguageClientMessage::Open {
        doc: "leaf1".into(),
        language,
        text: "NEEDS 26.3.1\nset / bogus\n".into(),
    });
    until(&handle, server(language, SrServerStatus::Missing)).await;
    assert!(!sandbox.data().join("srpls").exists());

    handle.send(SrLanguageClientMessage::Setup {
        language,
        version: None,
    });
    until(&handle, server(language, SrServerStatus::Running)).await;
    let srpls = sandbox.data().join("srpls");
    assert!(srpls.join(SRPLS_VERSION).join("srpls").is_file());
    until(&handle, |message| match message {
        SrLanguageServerMessage::Document { state, .. } => {
            (state.download_version.as_deref() == Some("26.3.1")).then_some(())
        }
        _ => None,
    })
    .await;
    assert!(srpls.join("model-tags-srlinux.json").is_file());

    handle.send(SrLanguageClientMessage::Setup {
        language,
        version: Some("26.3.1".into()),
    });
    until(&handle, |message| match message {
        SrLanguageServerMessage::Document { state, .. } => {
            (state.models_loaded == Some(true) && state.loading_models.is_none()).then_some(())
        }
        _ => None,
    })
    .await;
    let models = sandbox.home().join(".srpls/srlinux/yang/srlinux_26.3.1");
    assert!(models.join("a.yang").is_file());
    let status = sandbox.backend.sr_language_status().await.unwrap();
    assert_eq!(
        json!(status.models.srlinux),
        json!([{ "version": "26.3.1", "bytes": 11 }])
    );
    assert!(status.server_installed);
    sandbox.stop().await;
}
