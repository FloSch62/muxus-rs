//! Port of the route half of tests/unit/server/local-file-browser.test.ts: the connection
//! `local` is this computer's files, served by the same operations as a host's. The token
//! check has no counterpart, since there is no HTTP server.

use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::Problem;
use crate::sftp::progress::ByteProgress;
use crate::sftp::types::{SftpCopyRequest, SftpCopySource, SftpEntryType, SftpFileSaveRequest};

const LOCAL: &str = "local";

/// The scratch folder of the fixture as the file browser writes it.
fn here(fx: &Fixture) -> String {
    let root = fx.here.path().canonicalize().unwrap();
    root.to_str().unwrap().to_string()
}

fn write(fx: &Fixture, name: &str, bytes: &[u8]) -> PathBuf {
    let path = fx.here.path().join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    path
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn request(from_conn: &str, from: String, to: String, overwrite: bool) -> SftpCopyRequest {
    SftpCopyRequest {
        from: SftpCopySource {
            conn_id: from_conn.to_string(),
            path: from,
        },
        path: to,
        overwrite: overwrite.then_some(true),
    }
}

async fn copy(fx: &Fixture, conn_id: &str, request: &SftpCopyRequest) -> Result<(), Problem> {
    fx.service.copy(conn_id, request, &mut |_| {}).await
}

/// Every file the operations opened is closed again; closing is not waited for by the answer.
async fn all_closed(fx: &Fixture) {
    assert!(eventually(|| fx.service.local_files().open_files() == 0).await);
}

#[tokio::test]
async fn lists_a_folder_saying_what_each_link_leads_to() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    let notes = write(&fx, "notes.txt", b"hello");
    std::fs::create_dir(fx.here.path().join("logs")).unwrap();
    std::os::unix::fs::symlink(fx.here.path().join("logs"), fx.here.path().join("to-logs"))
        .unwrap();
    std::os::unix::fs::symlink(&notes, fx.here.path().join("to-notes")).unwrap();
    std::os::unix::fs::symlink(
        fx.here.path().join("nowhere"),
        fx.here.path().join("broken"),
    )
    .unwrap();

    let listing = fx.service.list(LOCAL, &here).await.unwrap();

    assert_eq!(listing.path, here);
    let entry = |name: &str| {
        listing
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
    };
    assert_eq!(entry("notes.txt").kind, SftpEntryType::File);
    assert_eq!(entry("notes.txt").size, Some(5));
    assert_eq!(entry("logs").kind, SftpEntryType::Dir);
    // A file of this computer is opened in place, never dragged out to download.
    assert!(
        listing
            .entries
            .iter()
            .all(|entry| entry.download_ticket.is_none())
    );
    assert_eq!(entry("to-logs").kind, SftpEntryType::Link);
    assert_eq!(entry("to-logs").target, Some(SftpEntryType::Dir));
    assert_eq!(entry("to-notes").target, Some(SftpEntryType::File));
    assert_eq!(entry("broken").kind, SftpEntryType::Link);
    assert_eq!(entry("broken").target, None);
    // No connection is held for this computer's files.
    assert_eq!(fx.sftp_leases(), 0);
}

#[tokio::test]
async fn starts_in_the_home_folder() {
    let fx = Fixture::new().await;
    assert_eq!(fx.service.home(LOCAL).await.unwrap().path, here(&fx));
}

#[tokio::test]
async fn answers_a_folder_that_is_not_there_like_a_remote_one() {
    let fx = Fixture::new().await;
    let missing = fx
        .service
        .list(LOCAL, &format!("{}/missing", here(&fx)))
        .await
        .unwrap_err();
    assert!(missing.status >= 400);
    assert_eq!(missing.message, "No such file");
}

#[tokio::test]
async fn reads_a_text_file_with_what_a_save_needs_to_know_about_it() {
    let fx = Fixture::new().await;
    let notes = write(&fx, "notes.txt", "h\u{e9}llo\n".as_bytes());
    std::fs::set_permissions(&notes, std::fs::Permissions::from_mode(0o640)).unwrap();
    let path = format!("{}/notes.txt", here(&fx));

    let opened = fx.service.read_file(LOCAL, &path).await.unwrap();

    assert_eq!(opened.path, path);
    assert_eq!(opened.content, "h\u{e9}llo\n");
    assert_eq!(opened.size, 7);
    assert!(opened.mtime_ms.unwrap() > 1_700_000_000_000);
    assert_eq!(opened.mode, Some(0o640));
    all_closed(&fx).await;

    // And a save replaces it, keeping its permissions.
    let saved = fx
        .service
        .save_file(
            LOCAL,
            &path,
            &SftpFileSaveRequest {
                content: "changed\n".into(),
                expected_mtime_ms: opened.mtime_ms,
                force: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(saved.size, 8);
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "changed\n");
    assert_eq!(
        std::fs::metadata(&notes).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(names(fx.here.path()), ["notes.txt"]);
    all_closed(&fx).await;
}

#[tokio::test]
async fn says_with_a_code_why_a_file_is_not_one_for_the_editor() {
    let fx = Fixture::new().await;
    write(&fx, "shot.png", &[0x89, 0x50, 0x4e, 0x47, 0x00, 0x01]);
    write(&fx, "latin1.txt", &[0x63, 0x61, 0x66, 0xe9]);
    // Sparse: just over the most the editor opens.
    let big = std::fs::File::create(fx.here.path().join("big.log")).unwrap();
    big.set_len(8 * 1024 * 1024 + 1).unwrap();
    let here = here(&fx);
    let read = async |name: &str| {
        fx.service
            .read_file(LOCAL, &format!("{here}/{name}"))
            .await
            .unwrap_err()
    };

    let (binary, encoding, large) = (
        read("shot.png").await,
        read("latin1.txt").await,
        read("big.log").await,
    );

    assert_eq!(
        (binary.status, binary.code.as_deref()),
        (415, Some("EDITOR_BINARY_FILE"))
    );
    assert_eq!(
        (encoding.status, encoding.code.as_deref()),
        (415, Some("EDITOR_NOT_UTF8"))
    );
    assert_eq!(
        (large.status, large.code.as_deref()),
        (413, Some("EDITOR_FILE_TOO_LARGE"))
    );
    assert_eq!(
        large.message,
        "files larger than 8 MiB cannot be opened in the editor"
    );
    all_closed(&fx).await;
}

#[tokio::test]
async fn turns_down_a_folder_a_link_and_a_file_that_is_not_there_leaving_nothing_open() {
    let fx = Fixture::new().await;
    std::fs::create_dir(fx.here.path().join("logs")).unwrap();
    let notes = write(&fx, "notes.txt", b"hello");
    std::os::unix::fs::symlink(&notes, fx.here.path().join("link.txt")).unwrap();
    let here = here(&fx);
    let read = async |name: &str| {
        fx.service
            .read_file(LOCAL, &format!("{here}/{name}"))
            .await
            .unwrap_err()
    };

    let folder = read("logs").await;
    assert_eq!(folder, Problem::bad_request("cannot edit a directory"));
    let missing = read("missing.txt").await;
    assert!(missing.status >= 400);
    assert_eq!(missing.message, "No such file");
    let link = read("link.txt").await;
    assert_eq!(
        (link.status, link.code.as_deref()),
        (409, Some("SFTP_EDITOR_SYMLINK"))
    );
    all_closed(&fx).await;
}

#[tokio::test]
async fn hands_over_the_bytes_of_any_file_with_its_size_and_time() {
    let fx = Fixture::new().await;
    let bytes = [0x89, 0x50, 0x4e, 0x47, 0x00, 0x01, 0x02];
    write(&fx, "shot.png", &bytes);

    let download = fx
        .service
        .download(LOCAL, &format!("{}/shot.png", here(&fx)))
        .await
        .unwrap();

    assert_eq!(download.size, Some(7));
    assert!(download.mtime_ms.unwrap() > 1_700_000_000_000);
    assert_eq!(download.read_all().await.unwrap(), bytes);
    all_closed(&fx).await;
}

#[tokio::test]
async fn answers_a_download_of_a_file_that_is_not_there_with_the_error_leaving_nothing_open() {
    let fx = Fixture::new().await;
    let missing = fx
        .service
        .download(LOCAL, &format!("{}/missing.png", here(&fx)))
        .await
        .unwrap_err();
    assert!(missing.status >= 400);
    assert_eq!(missing.message, "No such file");
    all_closed(&fx).await;
}

#[tokio::test]
async fn creates_renames_and_deletes() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    fx.service
        .mkdir(LOCAL, &format!("{here}/a/b/c"), true)
        .await
        .unwrap();
    write(&fx, "a/b/c/deep.txt", b"x");

    fx.service
        .rename(LOCAL, &format!("{here}/a"), &format!("{here}/z"))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(fx.here.path().join("z/b/c/deep.txt")).unwrap(),
        "x"
    );

    fx.service
        .delete(LOCAL, &format!("{here}/z"))
        .await
        .unwrap();
    assert!(names(fx.here.path()).is_empty());
}

#[tokio::test]
async fn copies_a_file_reporting_its_progress() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    let bytes: Vec<u8> = b"muxus"
        .iter()
        .copied()
        .cycle()
        .take(3 * 1024 * 1024)
        .collect();
    write(&fx, "source.bin", &bytes);
    std::fs::create_dir(fx.here.path().join("out")).unwrap();
    let mut progress: Vec<ByteProgress> = Vec::new();

    fx.service
        .copy(
            LOCAL,
            &request(
                LOCAL,
                format!("{here}/source.bin"),
                format!("{here}/out/copy.bin"),
                false,
            ),
            &mut |update| progress.push(update),
        )
        .await
        .unwrap();

    let last = progress.last().unwrap();
    assert_eq!(
        (last.loaded, last.total),
        (bytes.len() as u64, Some(bytes.len() as u64))
    );
    assert_eq!(
        std::fs::read(fx.here.path().join("out/copy.bin")).unwrap(),
        bytes
    );
    // Written beside the file under another name, and nothing of that is left.
    assert_eq!(names(&fx.here.path().join("out")), ["copy.bin"]);
    all_closed(&fx).await;
}

#[tokio::test]
async fn keeps_an_existing_file_until_told_to_replace_it() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    write(&fx, "new.txt", b"new");
    let old = write(&fx, "old.txt", b"old");

    let refused = copy(
        &fx,
        LOCAL,
        &request(
            LOCAL,
            format!("{here}/new.txt"),
            format!("{here}/old.txt"),
            false,
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(
        (refused.status, refused.code.as_deref()),
        (409, Some("SFTP_DESTINATION_EXISTS"))
    );
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");

    copy(
        &fx,
        LOCAL,
        &request(
            LOCAL,
            format!("{here}/new.txt"),
            format!("{here}/old.txt"),
            true,
        ),
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(&old).unwrap(), "new");
}

#[tokio::test]
async fn refuses_what_is_not_a_copy_of_one_file_onto_another() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    let a = write(&fx, "a.txt", b"a");
    std::fs::create_dir(fx.here.path().join("folder")).unwrap();
    let code = async |request: SftpCopyRequest| {
        let refused = copy(&fx, LOCAL, &request).await.unwrap_err();
        (refused.status, refused.code)
    };

    assert_eq!(
        code(request(
            LOCAL,
            format!("{here}/folder"),
            format!("{here}/b"),
            false
        ))
        .await,
        (400, Some("SFTP_NOT_A_FILE".into()))
    );
    assert_eq!(
        code(request(
            LOCAL,
            format!("{here}/a.txt"),
            format!("{here}/folder"),
            false
        ))
        .await,
        (409, Some("SFTP_DESTINATION_IS_DIRECTORY".into()))
    );
    // Replacing a file with itself would empty it.
    assert_eq!(
        code(request(
            LOCAL,
            format!("{here}/a.txt"),
            format!("{here}/a.txt"),
            true
        ))
        .await,
        (409, Some("SFTP_SAME_FILE".into()))
    );
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "a");
    assert_eq!(
        code(request(LOCAL, String::new(), format!("{here}/b"), false))
            .await
            .0,
        400
    );
    assert_eq!(
        code(request("gone", "/a".into(), format!("{here}/b"), false))
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn copies_between_this_computer_and_a_session_and_lets_the_session_go_afterwards() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    write(&fx, "up.txt", b"going up");
    fx.write("/remote/down.txt", "coming down");

    copy(
        &fx,
        &fx.conn_id,
        &request(
            LOCAL,
            format!("{here}/up.txt"),
            "/remote/up.txt".into(),
            false,
        ),
    )
    .await
    .unwrap();
    assert_eq!(fx.read("/remote/up.txt"), "going up");
    assert!(eventually(|| fx.sftp_leases() == 0).await);

    copy(
        &fx,
        LOCAL,
        &request(
            &fx.conn_id,
            "/remote/down.txt".into(),
            format!("{here}/down.txt"),
            false,
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(fx.here.path().join("down.txt")).unwrap(),
        "coming down"
    );
    assert!(eventually(|| fx.sftp_leases() == 0).await);
    all_closed(&fx).await;
}

#[tokio::test]
async fn copies_from_one_folder_of_a_session_to_another() {
    let fx = Fixture::new().await;
    fx.write("/srv/a/report.txt", "report");
    fx.mkdir("/srv/b");

    copy(
        &fx,
        &fx.conn_id,
        &request(
            &fx.conn_id,
            "/srv/a/report.txt".into(),
            "/srv/b/report.txt".into(),
            false,
        ),
    )
    .await
    .unwrap();

    assert_eq!(fx.read("/srv/b/report.txt"), "report");
    assert_eq!(names(&fx.local("/srv/b")), ["report.txt"]);
    assert!(eventually(|| fx.sftp_leases() == 0).await);
}

#[tokio::test]
async fn gives_a_new_copy_the_permissions_of_its_source() {
    let fx = Fixture::new().await;
    let here = here(&fx);
    let run = write(&fx, "run.sh", b"#!/bin/sh\n");
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o700)).unwrap();

    copy(
        &fx,
        LOCAL,
        &request(
            LOCAL,
            format!("{here}/run.sh"),
            format!("{here}/copy.sh"),
            false,
        ),
    )
    .await
    .unwrap();

    // What was asked for, narrowed by the umask as for any new file: the owner's bits stay.
    let mode = std::fs::metadata(fx.here.path().join("copy.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o700, 0o700);
    assert_eq!(mode & 0o077, 0);
}
