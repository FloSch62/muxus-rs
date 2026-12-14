//! Port of the host list metadata case of tests/unit/server/ssh-routes.test.ts.

mod support;

use serde_json::json;
use support::{body, start};

#[tokio::test]
async fn reads_every_hosts_metadata_and_folder_from_one_read() {
    let sandbox = start().await;
    sandbox.write_ssh_config(&[
        "Host web-1",
        "  HostName 203.0.113.11",
        "Host web-2",
        "  HostName 203.0.113.12",
        "Host db",
        "  HostName 203.0.113.20",
    ]);
    let backend = &sandbox.backend;
    backend
        .patch_ssh_host_metadata(
            "web-1",
            body(json!({ "group": "Prod", "color": "#d32f2f" })),
        )
        .await
        .unwrap();
    backend
        .patch_ssh_host_metadata("web-2", body(json!({ "group": "Prod" })))
        .await
        .unwrap();
    backend
        .put_folder_settings(body(json!({
            "path": "Prod",
            "auth": { "user": "deploy", "port": 2222 },
        })))
        .await
        .unwrap();

    let hosts = backend.ssh_config().await.unwrap().hosts;
    let aliases: Vec<&str> = hosts.iter().map(|host| host.alias.as_str()).collect();
    assert_eq!(aliases, ["db", "web-1", "web-2"]);
    assert_eq!(hosts[0].resolved.port, 22);
    assert!(hosts[0].metadata.is_none());
    for host in &hosts[1..] {
        assert_eq!(host.resolved.user.as_deref(), Some("deploy"));
        assert_eq!(host.resolved.port, 2222);
        assert_eq!(
            host.metadata.as_ref().unwrap().group.as_deref(),
            Some("Prod")
        );
    }
    assert_eq!(
        hosts[1].metadata.as_ref().unwrap().color.as_deref(),
        Some("#d32f2f")
    );
    assert_eq!(hosts[2].metadata.as_ref().unwrap().color, None);
}
