//! Ports of `tests/unit/server/sr-language-models.test.ts`: model archives, release versions,
//! the catalog of Nokia's releases, and the download of srpls itself.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use muxus_core::sr_language::SrLanguageId;
use muxus_session::sr_language::install::{
    install_srpls, installed_srpls_versions, remove_other_srpls_versions, srpls_binary_path,
};
use muxus_session::sr_language::models::{
    ParsedVersion, compare_versions, directory_bytes, installed_versions, model_directory,
    nearest_version, parse_version, remove_models,
};
use muxus_session::sr_language::tar::{ExtractOptions, extract_tar_gz, safe_entry_path_on};
use muxus_session::sr_language::{
    ModelCatalog, ModelCatalogOptions, SrHttp, SrHttpResponse, SrplsAsset,
};
use serde_json::json;
use sha2::Digest as _;

use crate::sr_language_support::{
    FakeHttp, entry, gzip, json_response, pax_record, scratch, tar_gz, tree,
};

/// Unpack `pieces` as they would arrive from the network.
async fn extract(
    pieces: Vec<Vec<u8>>,
    destination: &Path,
    options: ExtractOptions,
) -> Result<muxus_session::sr_language::tar::ExtractResult, String> {
    let mut response = SrHttpResponse::pieces(200, pieces.into_iter().map(Ok).collect());
    extract_tar_gz(response.body.as_mut(), destination, options)
        .await
        .map_err(|error| error.0)
}

const STRIP_TOP: ExtractOptions = ExtractOptions {
    strip: 1,
    max_bytes: None,
};

// --- model archives ------------------------------------------------------------------------

#[tokio::test]
async fn unpacks_folders_and_files_below_the_top_folder_with_long_names_from_pax_and_gnu_headers() {
    let scratch = scratch();
    let long_folder = format!("{}dir", "deep-".repeat(25));
    let big = vec![b'y'; 300_000];
    let archive = tar_gz(&[
        entry(
            "pax_global_header",
            b'g',
            pax_record("comment", "abc123"),
            "",
        ),
        entry("nokia-models-abc123/", b'5', "", ""),
        entry("nokia-models-abc123/README.md", b'0', "models", ""),
        entry(
            "PaxHeader",
            b'x',
            pax_record("path", &format!("nokia-models-abc123/{long_folder}/a.yang")),
            "",
        ),
        entry("truncated-name", b'0', "module a {}", ""),
        entry(
            "././@LongLink",
            b'L',
            format!("nokia-models-abc123/{long_folder}/b.yang\0"),
            "",
        ),
        entry("truncated-too", b'0', "module b {}", ""),
        entry("big.yang", b'0', &big, "nokia-models-abc123/yang"),
        entry("nokia-models-abc123/link.yang", b'2', "", ""),
    ]);
    let out = scratch.path().join("out");

    let result = extract(vec![archive], &out, STRIP_TOP).await.unwrap();

    assert_eq!(result.files, 4);
    assert_eq!(
        tree(&out),
        [
            "README.md".to_string(),
            format!("{long_folder}/"),
            format!("{long_folder}/a.yang"),
            format!("{long_folder}/b.yang"),
            "yang/".to_string(),
            "yang/big.yang".to_string(),
        ]
    );
    assert_eq!(
        std::fs::read_to_string(out.join(&long_folder).join("b.yang")).unwrap(),
        "module b {}"
    );
    assert_eq!(
        std::fs::metadata(out.join("yang").join("big.yang"))
            .unwrap()
            .len(),
        big.len() as u64
    );
}

#[tokio::test]
async fn reads_an_archive_that_arrives_a_few_bytes_at_a_time() {
    let scratch = scratch();
    let archive = tar_gz(&[
        entry("top/a.yang", b'0', "x".repeat(1500), ""),
        entry("top/b.yang", b'0', "y", ""),
    ]);
    let pieces = archive.chunks(7).map(<[u8]>::to_vec).collect();
    let out = scratch.path().join("out");
    extract(pieces, &out, STRIP_TOP).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("a.yang")).unwrap(),
        "x".repeat(1500)
    );
    assert_eq!(std::fs::read_to_string(out.join("b.yang")).unwrap(), "y");
}

#[tokio::test]
async fn writes_nothing_outside_the_destination() {
    let scratch = scratch();
    let archive = tar_gz(&[
        entry("top/../../escape.txt", b'0', "no", ""),
        entry("/etc/absolute.txt", b'0', "no", ""),
        entry("top/ok.txt", b'0', "yes", ""),
    ]);
    extract(vec![archive], &scratch.path().join("out"), STRIP_TOP)
        .await
        .unwrap();
    assert_eq!(tree(scratch.path()), ["out/", "out/ok.txt"]);

    for windows in [false, true] {
        assert_eq!(safe_entry_path_on("top/../x", 1, windows), None);
        assert_eq!(safe_entry_path_on("top\\x", 1, windows), None);
        assert_eq!(safe_entry_path_on("/top/x", 1, windows), None);
        assert_eq!(safe_entry_path_on("top/", 1, windows), None);
        assert_eq!(
            safe_entry_path_on("./top/./a/b", 1, windows),
            Some("a/b".into())
        );
    }
}

#[tokio::test]
async fn stops_on_an_archive_that_unpacks_too_large_and_on_something_that_is_not_tar() {
    let scratch = scratch();
    let too_large = extract(
        vec![tar_gz(&[entry("top/a", b'0', "x".repeat(2000), "")])],
        &scratch.path().join("a"),
        ExtractOptions {
            strip: 1,
            max_bytes: Some(1000),
        },
    )
    .await
    .unwrap_err();
    assert!(too_large.contains("larger than allowed"), "{too_large}");
    let not_tar = extract(
        vec![gzip(&[b'z'; 1024])],
        &scratch.path().join("b"),
        ExtractOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(not_tar.contains("not a tar archive"), "{not_tar}");
}

// Not in the TypeScript tests: what the unpacker says of the ways a download can be cut short.
#[tokio::test]
async fn says_when_an_archive_stops_short() {
    let scratch = scratch();
    let archive = tar_gz(&[entry("top/a.yang", b'0', "x".repeat(100_000), "")]);
    let half = extract(
        vec![archive[..archive.len() / 2].to_vec()],
        &scratch.path().join("a"),
        STRIP_TOP,
    )
    .await
    .unwrap_err();
    assert_eq!(half, "unexpected end of file");
    // A tar that ends inside an entry, in a gzip stream that is whole.
    let mut cut = entry("top/a.yang", b'0', "x".repeat(2000), "");
    cut.truncate(1000);
    let inside = extract(vec![gzip(&cut)], &scratch.path().join("b"), STRIP_TOP)
        .await
        .unwrap_err();
    assert_eq!(inside, "archive ends in the middle of an entry");
    let not_gzip = extract(
        vec![b"<html>rate limited</html>".to_vec()],
        &scratch.path().join("c"),
        STRIP_TOP,
    )
    .await
    .unwrap_err();
    assert!(!not_gzip.is_empty());
}

// --- release versions ----------------------------------------------------------------------

#[test]
fn reads_sr_os_and_sr_linux_releases() {
    let version = |major, minor, revision| {
        Some(ParsedVersion {
            major,
            minor,
            revision,
        })
    };
    assert_eq!(parse_version("25.10.R1"), version(25, 10, 1));
    assert_eq!(parse_version("25.10.r12"), version(25, 10, 12));
    assert_eq!(parse_version("26.3.1"), version(26, 3, 1));
    assert_eq!(parse_version("25.10"), version(25, 10, -1));
    assert_eq!(parse_version("latest"), None);
    let mut releases = vec!["24.10.R5", "25.3.R1", "25.10.R2", "25.10.R10", "23.7.R1"];
    releases.sort_by(|left, right| compare_versions(left, right));
    assert_eq!(
        releases,
        ["23.7.R1", "24.10.R5", "25.3.R1", "25.10.R2", "25.10.R10"]
    );
}

#[test]
fn chooses_the_nearest_release_of_the_same_major_minor() {
    let published = ["25.10.R1", "25.10.R3", "25.10.R5", "26.3.R1"];
    let nearest = |requested: &str| nearest_version(requested, &published);
    assert_eq!(nearest("25.10.r3").as_deref(), Some("25.10.R3"));
    assert_eq!(nearest("25.10.R4").as_deref(), Some("25.10.R3"));
    assert_eq!(nearest("25.10.R9").as_deref(), Some("25.10.R5"));
    assert_eq!(nearest("26.3.R0").as_deref(), Some("26.3.R1"));
    assert_eq!(nearest("25.10").as_deref(), Some("25.10.R5"));
    assert_eq!(nearest("25.7.R1"), None);
    assert_eq!(nearest("nonsense"), None);
}

// --- model catalog -------------------------------------------------------------------------

fn catalog(
    scratch: &Path,
    http: Arc<dyn SrHttp>,
    now: Option<Arc<Mutex<f64>>>,
) -> Arc<ModelCatalog> {
    ModelCatalog::new(ModelCatalogOptions {
        cache_directory: scratch.to_path_buf(),
        home: Some(scratch.to_path_buf()),
        http,
        now: now.map(|now| -> muxus_session::sr_language::models::Clock {
            Arc::new(move || *now.lock().unwrap())
        }),
        runtime: tokio::runtime::Handle::current(),
    })
}

#[tokio::test]
async fn reads_every_page_of_tags_once_keeps_them_twelve_hours_and_keeps_the_old_list_offline() {
    let scratch = scratch();
    let offline = Arc::new(AtomicBool::new(false));
    let now = Arc::new(Mutex::new(1_000_000.0));
    let page1: Vec<_> = (0..100)
        .map(|index| {
            if index == 0 {
                json!({ "name": "sros_26.3.r1" })
            } else {
                json!({ "name": format!("unrelated-{index}") })
            }
        })
        .collect();
    let http = FakeHttp::new({
        let offline = offline.clone();
        move |url| {
            if offline.load(Ordering::SeqCst) {
                return Err("offline".into());
            }
            Ok(json_response(if url.ends_with("page=1") {
                json!(page1)
            } else {
                json!([{ "name": "sros_25.10.r1" }, { "name": "sros_25.10.r3" }])
            }))
        }
    });
    let catalog_of = || catalog(scratch.path(), http.clone(), Some(now.clone()));
    let first = catalog_of();
    let expected = ["26.3.R1", "25.10.R3", "25.10.R1"];

    assert_eq!(first.available(SrLanguageId::Sros).await, expected);
    assert_eq!(http.calls().len(), 2);
    assert_eq!(
        http.calls()[0],
        "https://api.github.com/repos/nokia/7x50_YangModels/tags?per_page=100&page=1"
    );
    first.available(SrLanguageId::Sros).await;
    assert_eq!(http.calls().len(), 2);

    // A new process reads the list from disk.
    let reopened = catalog_of();
    assert_eq!(reopened.available(SrLanguageId::Sros).await, expected);
    assert_eq!(http.calls().len(), 2);
    // In the shape the TypeScript reads and writes.
    let cached: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(scratch.path().join("model-tags-sros.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        cached,
        json!({
            "fetchedAt": 1_000_000,
            "tags": { "25.10.R1": "sros_25.10.r1", "25.10.R3": "sros_25.10.r3", "26.3.R1": "sros_26.3.r1" },
        })
    );

    *now.lock().unwrap() += 13.0 * 60.0 * 60.0 * 1000.0;
    offline.store(true, Ordering::SeqCst);
    assert_eq!(first.available(SrLanguageId::Sros).await, expected);
    assert_eq!(http.calls().len(), 3);
}

#[tokio::test]
async fn downloads_the_nearest_published_models_into_place_shared_by_callers_asking_at_once() {
    let scratch = scratch();
    let archive = tar_gz(&[
        entry(
            "pax_global_header",
            b'g',
            pax_record("comment", "c0ffee"),
            "",
        ),
        entry(
            "srl_nokia-interfaces.yang",
            b'0',
            "module srl_nokia-interfaces {}",
            "nokia-srlinux-yang-models-c0ffee/srlinux-yang-models/srl_nokia/models/interfaces",
        ),
    ]);
    let size = archive.len() as u64;
    let http = FakeHttp::new(move |url| {
        if url.contains("/tags?") {
            return Ok(json_response(json!([
                { "name": "v26.3.1" }, { "name": "v26.3.2" }, { "name": "v25.10.3" },
            ])));
        }
        Ok(SrHttpResponse::bytes(200, archive.clone()))
    });
    let catalog = catalog(scratch.path(), http.clone(), None);
    let progress = Arc::new(Mutex::new(Vec::new()));
    let tarballs = || -> Vec<String> {
        http.calls()
            .into_iter()
            .filter(|url| url.contains("/tarball/"))
            .collect()
    };

    let seen = progress.clone();
    let (first, second) = tokio::join!(
        catalog.download(
            SrLanguageId::Srlinux,
            "26.3.4",
            Some(Arc::new(move |update| seen
                .lock()
                .unwrap()
                .push(update.received))),
        ),
        catalog.download(SrLanguageId::Srlinux, "26.3.4", None),
    );

    assert_eq!(first.unwrap(), "26.3.2");
    assert_eq!(second.unwrap(), "26.3.2");
    assert_eq!(
        tarballs(),
        ["https://api.github.com/repos/nokia/srlinux-yang-models/tarball/refs/tags/v26.3.2"]
    );
    assert_eq!(progress.lock().unwrap().last(), Some(&size));
    let home = Some(scratch.path());
    let directory = model_directory(SrLanguageId::Srlinux, "26.3.2", home);
    assert_eq!(
        directory,
        scratch
            .path()
            .join(".srpls")
            .join("srlinux")
            .join("yang")
            .join("srlinux_26.3.2")
    );
    assert_eq!(
        std::fs::read_to_string(
            directory
                .join("srlinux-yang-models/srl_nokia/models/interfaces/srl_nokia-interfaces.yang")
        )
        .unwrap(),
        "module srl_nokia-interfaces {}"
    );
    assert_eq!(
        installed_versions(SrLanguageId::Srlinux, home).await,
        ["26.3.2"]
    );
    assert_eq!(
        directory_bytes(&directory).await,
        "module srl_nokia-interfaces {}".len() as u64
    );
    // Nothing of the unpacking is left beside it.
    assert_eq!(
        tree(directory.parent().unwrap())
            .iter()
            .filter(|path| path.starts_with('.'))
            .count(),
        0
    );

    // Already there: nothing is downloaded again.
    catalog
        .download(SrLanguageId::Srlinux, "26.3.2", None)
        .await
        .unwrap();
    assert_eq!(tarballs().len(), 1);

    assert!(
        remove_models(SrLanguageId::Srlinux, "26.3.2", home)
            .await
            .unwrap()
    );
    assert!(
        !remove_models(SrLanguageId::Srlinux, "26.3.2", home)
            .await
            .unwrap()
    );
    assert!(
        installed_versions(SrLanguageId::Srlinux, home)
            .await
            .is_empty()
    );
    // Only a release names models to remove.
    assert!(
        !remove_models(SrLanguageId::Srlinux, "../../etc", home)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn fails_a_download_that_breaks_off_and_leaves_no_half_release_behind() {
    let scratch = scratch();
    let archive = tar_gz(&[entry("top/a.yang", b'0', "x".repeat(100_000), "")]);
    let http = FakeHttp::new(move |url| {
        if url.contains("/tags?") {
            return Ok(json_response(json!([{ "name": "sros_25.10.r1" }])));
        }
        Ok(SrHttpResponse::pieces(
            200,
            vec![
                Ok(archive[..archive.len() / 2].to_vec()),
                Err("connection reset".into()),
            ],
        ))
    });
    let catalog = catalog(scratch.path(), http, None);

    let failed = catalog
        .download(SrLanguageId::Sros, "25.10.R1", None)
        .await
        .unwrap_err();
    assert!(failed.0.contains("connection reset"), "{failed}");
    let left: Vec<_> = std::fs::read_dir(scratch.path().join(".srpls").join("sros").join("yang"))
        .unwrap()
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn says_when_nokia_published_no_models_for_a_release() {
    let scratch = scratch();
    let http = FakeHttp::new(|_| Ok(json_response(json!([{ "name": "sros_25.10.r1" }]))));
    let catalog = catalog(scratch.path(), http, None);
    let failed = catalog
        .download(SrLanguageId::Sros, "19.10.R1", None)
        .await
        .unwrap_err();
    assert!(
        failed
            .0
            .contains("Nokia published no YANG models for 19.10.R1"),
        "{failed}"
    );
}

// Not in the TypeScript tests: the two other ways a download of models ends without models.
#[tokio::test]
async fn says_when_the_list_of_releases_cannot_be_read_or_github_refuses_the_models() {
    let scratch = scratch();
    let offline = catalog(
        scratch.path(),
        FakeHttp::new(|_| Err("offline".into())),
        None,
    );
    let failed = offline
        .download(SrLanguageId::Sros, "25.10.R1", None)
        .await
        .unwrap_err();
    assert_eq!(
        failed.0,
        "The list of releases could not be read from GitHub."
    );

    let other = crate::sr_language_support::scratch();
    let limited = catalog(
        other.path(),
        FakeHttp::new(|url| {
            if url.contains("/tags?") {
                return Ok(json_response(json!([{ "name": "sros_25.10.r1" }])));
            }
            Ok(SrHttpResponse::bytes(403, "rate limit exceeded"))
        }),
        None,
    );
    let failed = limited
        .download(SrLanguageId::Sros, "25.10.R1", None)
        .await
        .unwrap_err();
    assert_eq!(failed.0, "GitHub answered 403 for the 25.10.R1 models.");
}

// --- srpls download ------------------------------------------------------------------------

const PROGRAM: &[u8] = b"#!/bin/sh\necho srpls\n";

fn asset() -> SrplsAsset {
    SrplsAsset {
        name: "srpls-linux-amd64".into(),
        url: "https://example.invalid/srpls-linux-amd64".into(),
        sha256: sha2::Sha256::digest(PROGRAM)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    }
}

#[tokio::test]
async fn keeps_the_program_only_when_its_digest_is_the_pinned_one() {
    let scratch = scratch();
    let asset = asset();
    let binary = scratch.path().join("bin").join("0.1.8").join("srpls");
    let progress = Mutex::new(Vec::new());
    let http = FakeHttp::new(|_| Ok(SrHttpResponse::bytes(200, PROGRAM)));
    install_srpls(&binary, Some(&asset), http.as_ref(), &|update| {
        progress
            .lock()
            .unwrap()
            .push((update.received, update.total));
    })
    .await
    .unwrap();
    assert_eq!(http.calls(), std::slice::from_ref(&asset.url));
    assert_eq!(std::fs::read(&binary).unwrap(), PROGRAM);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&binary).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    let size = PROGRAM.len() as u64;
    assert_eq!(progress.lock().unwrap().last(), Some(&(size, Some(size))));
    // Nothing of the download is left beside the program.
    assert_eq!(tree(binary.parent().unwrap()), ["srpls"]);

    let other = scratch.path().join("other").join("srpls");
    let swapped = FakeHttp::new(|_| Ok(SrHttpResponse::bytes(200, "swapped")));
    let refused = install_srpls(&other, Some(&asset), swapped.as_ref(), &|_| {})
        .await
        .unwrap_err();
    assert!(
        refused.0.contains("not the release Muxus expects"),
        "{refused}"
    );
    assert!(!other.exists());
    assert!(!other.parent().unwrap().exists());

    // Not in the TypeScript tests: an answer that is not the program, and a system without one.
    let busy = FakeHttp::new(|_| Ok(SrHttpResponse::bytes(503, "busy")));
    let failed = install_srpls(&other, Some(&asset), busy.as_ref(), &|_| {})
        .await
        .unwrap_err();
    assert_eq!(failed.0, "GitHub answered 503 for srpls-linux-amd64.");
    let none = install_srpls(&other, None, busy.as_ref(), &|_| {})
        .await
        .unwrap_err();
    assert_eq!(none.0, "srpls has no build for this computer.");
}

#[tokio::test]
async fn lists_the_releases_on_disk_newest_first_and_removes_all_but_the_one_kept() {
    let scratch = scratch();
    let asset = asset();
    let directory = scratch.path().join("srpls");
    for version in ["0.1.8", "0.1.10", "0.1.9", "0.2.0-rc.1"] {
        let binary = srpls_binary_path(&directory, Some(&asset), version);
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(binary, PROGRAM).unwrap();
    }
    // A release whose download never finished, and what else lives here.
    std::fs::create_dir_all(directory.join("0.1.7")).unwrap();
    std::fs::write(directory.join("0.1.7").join("srpls.1a2b.part"), "half").unwrap();
    std::fs::write(directory.join("tags-sros.json"), "{}").unwrap();
    std::fs::create_dir(directory.join("notes")).unwrap();

    assert_eq!(
        installed_srpls_versions(&directory, Some(&asset)).await,
        ["0.2.0-rc.1", "0.1.10", "0.1.9", "0.1.8"]
    );
    let mut removed = remove_other_srpls_versions(&directory, "0.1.10").await;
    removed.sort();
    assert_eq!(removed, ["0.1.7", "0.1.8", "0.1.9", "0.2.0-rc.1"]);
    let mut left: Vec<String> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["0.1.10", "notes", "tags-sros.json"]);
    assert_eq!(
        installed_srpls_versions(&directory, Some(&asset)).await,
        ["0.1.10"]
    );
    assert!(
        installed_srpls_versions(&scratch.path().join("nothing"), Some(&asset))
            .await
            .is_empty()
    );
}
