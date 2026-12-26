//! How long the file browser's work takes over a distant link: the three cases the 0.18
//! release notes of the TypeScript app give numbers for, at the same 50 ms round trip.
//!
//! The test server delays what goes to and from its SFTP subsystem, so a request sent ahead of
//! an answer costs nothing and one that waits costs a round trip, as on a real link. The
//! numbers are printed, not asserted: run them with
//! `cargo test -p muxus-ssh -p muxus-session --lib --tests -- --ignored --nocapture latency::`.

use std::time::{Duration, Instant};

use super::*;
use crate::sftp::progress::CancelSignal;
use crate::sftp::upload::{DropPayload, DroppedFile, SftpUploadDeps, upload_to_remote};

const ROUND_TRIP: Duration = Duration::from_millis(50);

/// A server at the end of a link with [`ROUND_TRIP`], which answers as OpenSSH's does.
async fn distant() -> Fixture {
    Fixture::with(
        SftpServerOptions {
            round_trip: Some(ROUND_TRIP),
            readdir_batch: Some(100),
            expand_path: true,
            ..SftpServerOptions::default()
        },
        |_| {},
    )
    .await
}

fn report(what: &str, started: Instant, round_trips: usize) {
    println!(
        "latency: {what}: {:.2} s ({round_trips} requests logged)",
        started.elapsed().as_secs_f64()
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, several seconds long"]
async fn uploading_40_small_files() {
    let fx = distant().await;
    fx.mkdir("/srv/in");
    let local = tempfile::tempdir().unwrap();
    let files = (0..40)
        .map(|index| {
            let source = local.path().join(format!("file-{index:02}.txt"));
            std::fs::write(&source, vec![b'x'; 4096]).unwrap();
            DroppedFile {
                source,
                relative_path: format!("file-{index:02}.txt"),
                size: 4096,
            }
        })
        .collect();
    let payload = DropPayload {
        files,
        directories: Vec::new(),
    };
    let deps = SftpUploadDeps {
        service: fx.service.clone(),
        confirm: |_| -> crate::connection::io::BoxFuture<'static, bool> {
            Box::pin(async { true })
        },
    };
    // The session is open already, as it is once a folder is on show.
    fx.service.list(&fx.conn_id, "/srv/in").await.unwrap();
    let before = fx.ops().len();
    let started = Instant::now();
    let result = upload_to_remote(
        &fx.conn_id,
        "/srv/in",
        &payload,
        &job(&CancelSignal::new()),
        None,
        &mut |_| {},
        &deps,
    )
    .await
    .unwrap();
    report("upload of 40 small files", started, fx.ops().len() - before);
    assert_eq!(result.uploaded, 40);
    assert_eq!(std::fs::read_dir(fx.local("/srv/in")).unwrap().count(), 40);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, several seconds long"]
async fn deleting_a_folder_of_120_files() {
    let fx = distant().await;
    for index in 0..120 {
        fx.write(&format!("/srv/out/file-{index:03}.txt"), "x");
    }
    fx.service.list(&fx.conn_id, "/srv").await.unwrap();
    let before = fx.ops().len();
    let started = Instant::now();
    fx.service.delete(&fx.conn_id, "/srv/out").await.unwrap();
    report(
        "deleting a folder of 120 files",
        started,
        fx.ops().len() - before,
    );
    assert!(!fx.exists("/srv/out"));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, several seconds long"]
async fn opening_a_folder_of_5000_files() {
    let fx = distant().await;
    for index in 0..5000 {
        fx.write(&format!("/srv/many/file-{index:04}.txt"), "x");
    }
    fx.service.list(&fx.conn_id, "/srv").await.unwrap();
    let before = fx.ops().len();
    let started = Instant::now();
    let listing = fx.service.list(&fx.conn_id, "/srv/many").await.unwrap();
    report(
        "opening a folder of 5,000 files",
        started,
        fx.ops().len() - before,
    );
    assert_eq!(listing.entries.len(), 5000);
}
