//! Port of tests/unit/server/sftp-delete.test.ts, over the test server instead of a tree in
//! memory: what is asked of the server is read from its log.

use super::*;
use crate::Problem;
use crate::sftp::service::{MAX_RECURSIVE_DELETE, delete_tree_with_budget};

fn files(fx: &Fixture, dir: &str, count: usize) {
    fx.mkdir(dir);
    for index in 0..count {
        std::fs::write(fx.local(&format!("{dir}/f{index}")), b"").unwrap();
    }
}

/// Where in the log the request is.
fn at(ops: &[String], request: &str) -> usize {
    ops.iter()
        .position(|op| op == request)
        .unwrap_or_else(|| panic!("{request} was never asked"))
}

#[tokio::test]
async fn removes_everything_children_before_their_folder() {
    let fx = Fixture::new().await;
    files(&fx, "/srv/old", 50);
    files(&fx, "/srv/old/a", 30);
    fx.mkdir("/srv/old/a/b/c");
    fx.mkdir("/srv/old/empty");

    fx.service.delete(&fx.conn_id, "/srv/old").await.unwrap();

    assert!(fx.exists("/srv"));
    assert!(!fx.exists("/srv/old"));
    let ops = fx.ops();
    assert_eq!(fx.ops_starting("remove ").len(), 80);
    assert!(at(&ops, "rmdir /srv/old/a/b/c") < at(&ops, "rmdir /srv/old/a/b"));
    assert!(at(&ops, "rmdir /srv/old/a/b") < at(&ops, "rmdir /srv/old/a"));
    assert!(at(&ops, "remove /srv/old/a/f29") < at(&ops, "rmdir /srv/old/a"));
    assert_eq!(ops.last().map(String::as_str), Some("rmdir /srv/old"));
}

#[tokio::test]
async fn walks_a_wide_and_deep_tree() {
    let fx = Fixture::new().await;
    for index in 0..20 {
        fx.write(&format!("/old/d{index}/e/f"), "");
    }

    fx.service.delete(&fx.conn_id, "/old").await.unwrap();

    assert!(!fx.exists("/old"));
    assert_eq!(fx.ops_starting("opendir ").len(), 41);
    assert_eq!(fx.ops_starting("rmdir ").len(), 41);
}

#[cfg(unix)]
#[tokio::test]
async fn removes_links_without_following_them() {
    let fx = Fixture::new().await;
    files(&fx, "/srv", 2);
    fx.mkdir("/old");
    std::os::unix::fs::symlink(fx.local("/srv"), fx.local("/old/current")).unwrap();
    let before = fx.ops().len();

    fx.service.delete(&fx.conn_id, "/old").await.unwrap();

    assert!(fx.exists("/srv/f0") && fx.exists("/srv/f1"));
    assert_eq!(
        fx.ops()[before..],
        [
            "lstat /old",
            "opendir /old",
            "remove /old/current",
            "rmdir /old"
        ]
    );
}

#[tokio::test]
async fn removes_as_many_entries_as_it_may_and_refuses_more_so_that_a_second_try_goes_on() {
    assert_eq!(MAX_RECURSIVE_DELETE, 10_000);
    let within = Fixture::new().await;
    files(&within, "/old/a", 19);
    delete_tree_with_budget(&within.service, &within.conn_id, "/old", 20)
        .await
        .unwrap();
    assert!(!within.exists("/old"));

    let beyond = Fixture::new().await;
    files(&beyond, "/old/a", 24);
    let refused = delete_tree_with_budget(&beyond.service, &beyond.conn_id, "/old", 20)
        .await
        .unwrap_err();
    assert_eq!(
        refused,
        Problem::bad_request("refusing to delete more than 20 entries")
    );
    // The folder counts, and stays with what is left in it.
    assert_eq!(beyond.ops_starting("remove ").len(), 19);
    assert!(beyond.ops_starting("rmdir ").is_empty());
    assert_eq!(
        std::fs::read_dir(beyond.local("/old/a")).unwrap().count(),
        5
    );
    delete_tree_with_budget(&beyond.service, &beyond.conn_id, "/old", 20)
        .await
        .unwrap();
    assert!(!beyond.exists("/old"));
}

#[tokio::test]
async fn gets_on_with_a_tree_of_more_folders_than_it_may_delete() {
    let fx = Fixture::new().await;
    for index in 0..30 {
        fx.mkdir(&format!("/old/d{index}"));
    }
    let refused = delete_tree_with_budget(&fx.service, &fx.conn_id, "/old", 20)
        .await
        .unwrap_err();
    assert!(refused.message.contains("refusing to delete"));
    assert_eq!(std::fs::read_dir(fx.local("/old")).unwrap().count(), 10);
}

#[tokio::test]
async fn stops_at_an_error_once_the_requests_under_way_are_answered_and_keeps_the_folders_above_it()
{
    let fx = Fixture::with(
        SftpServerOptions {
            stuck: vec!["/old/f3".into()],
            ..SftpServerOptions::default()
        },
        |_| {},
    )
    .await;
    files(&fx, "/old", 200);
    fx.mkdir("/old/z");

    let failed = fx.service.delete(&fx.conn_id, "/old").await.unwrap_err();

    assert_eq!(failed.message, "Permission denied");
    assert!(fx.exists("/old"));
    assert!(fx.exists("/old/f3"));
    let settled = fx.ops().len();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(fx.ops().len(), settled);
    assert!(
        fx.ops_starting("rmdir /old")
            .iter()
            .all(|op| op != "rmdir /old")
    );
}

#[tokio::test]
async fn reports_a_folder_that_cannot_be_listed() {
    let fx = Fixture::new().await;
    let missing = delete_tree_with_budget(&fx.service, &fx.conn_id, "/old", 20)
        .await
        .unwrap_err();
    assert_eq!(missing.message, "No such file");
}

#[tokio::test]
async fn works_on_a_server_that_manages_one_open_folder_and_stops_trying_more() {
    let fx = Fixture::with(
        SftpServerOptions {
            one_handle: true,
            ..SftpServerOptions::default()
        },
        |_| {},
    )
    .await;
    files(&fx, "/old", 100);
    for name in ["a", "b", "c", "d", "e", "f"] {
        files(&fx, &format!("/old/{name}"), 20);
    }

    fx.service.delete(&fx.conn_id, "/old").await.unwrap();

    assert!(!fx.exists("/old"));
    // Each folder is opened once, and the ones that were first asked for together once more.
    assert!(fx.ops_starting("opendir ").len() < 7 + 7);
}
