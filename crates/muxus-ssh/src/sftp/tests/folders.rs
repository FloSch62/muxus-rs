//! Port of tests/unit/server/sftp-folders.test.ts, over the test server.

use super::*;
#[cfg(unix)]
use crate::sftp::types::SftpEntryType;

#[cfg(unix)]
#[tokio::test]
async fn asks_for_the_real_path_and_the_content_at_once_and_says_what_each_link_leads_to() {
    let fx = Fixture::new().await;
    let log = fx.write("/srv/v2/app.log", "x");
    fx.mkdir("/srv/v2/logs");
    std::os::unix::fs::symlink(&log, fx.local("/srv/v2/current.log")).unwrap();
    std::os::unix::fs::symlink(fx.local("/srv/v2/logs"), fx.local("/srv/v2/to-logs")).unwrap();
    std::os::unix::fs::symlink(fx.local("/srv/v2/nowhere"), fx.local("/srv/v2/broken")).unwrap();
    let before = fx.ops().len();

    let listing = fx.service.list(&fx.conn_id, "/srv/v2").await.unwrap();

    let mut asked = fx.ops()[before..before + 2].to_vec();
    asked.sort();
    assert_eq!(asked, ["opendir /srv/v2", "realpath /srv/v2"]);
    assert_eq!(listing.path, "/srv/v2");
    let entry = |name: &str| {
        listing
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap()
    };
    assert_eq!(entry("app.log").kind, SftpEntryType::File);
    assert_eq!(entry("app.log").target, None);
    assert_eq!(entry("current.log").kind, SftpEntryType::Link);
    assert_eq!(entry("current.log").target, Some(SftpEntryType::File));
    assert_eq!(entry("to-logs").target, Some(SftpEntryType::Dir));
    assert_eq!(entry("broken").kind, SftpEntryType::Link);
    assert_eq!(entry("broken").target, None);
}

#[tokio::test]
async fn lists_a_long_folder_whole_on_a_server_that_takes_requests_ahead() {
    let fx = Fixture::with(
        SftpServerOptions {
            readdir_batch: Some(100),
            expand_path: true,
            ..SftpServerOptions::default()
        },
        |_| {},
    )
    .await;
    fx.mkdir("/srv/many");
    for index in 0..1234 {
        std::fs::write(fx.local(&format!("/srv/many/f{index}")), b"").unwrap();
    }

    let listing = fx.service.list(&fx.conn_id, "/srv/many").await.unwrap();

    let mut names: Vec<&str> = listing
        .entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 1234);
    // The folder is closed again, though nobody waited for it.
    assert!(eventually(|| fx.sftp.open_handles() == 0).await);
}

#[tokio::test]
async fn reports_a_folder_that_is_missing() {
    let fx = Fixture::new().await;
    let missing = fx.service.list(&fx.conn_id, "/gone").await.unwrap_err();
    assert_eq!(missing.message, "No such file");
}

#[tokio::test]
async fn creates_only_what_is_missing_parents_first() {
    let fx = Fixture::new().await;
    fx.mkdir("/srv/app");

    fx.service
        .mkdir(&fx.conn_id, "/srv/app/site/css", true)
        .await
        .unwrap();
    assert_eq!(
        fx.ops_starting("mkdir "),
        ["mkdir /srv/app/site", "mkdir /srv/app/site/css"]
    );
    assert!(fx.exists("/srv/app/site/css"));

    fx.service
        .mkdir(&fx.conn_id, "/srv/app/site", true)
        .await
        .unwrap();
    assert_eq!(fx.ops_starting("mkdir ").len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn refuses_to_go_through_a_link_or_a_file() {
    let fx = Fixture::new().await;
    fx.mkdir("/srv/real");
    std::os::unix::fs::symlink(fx.local("/srv/real"), fx.local("/srv/link")).unwrap();
    fx.write("/srv/file", "x");

    for site in ["/srv/link", "/srv/file"] {
        let refused = fx
            .service
            .mkdir(&fx.conn_id, &format!("{site}/css"), true)
            .await
            .unwrap_err();
        assert_eq!(refused.status, 500);
    }
    assert!(!fx.exists("/srv/real/css"));
}
