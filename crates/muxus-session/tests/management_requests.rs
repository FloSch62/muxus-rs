//! Port of tests/unit/server/management-request-routes.test.ts: the saved NETCONF and gNMI
//! request routes as `Backend` methods.

mod support;

use muxus_core::management::{ManagementProtocol, SavedManagementRequest};
use serde_json::json;
use support::start;

fn names(requests: &[SavedManagementRequest]) -> Vec<&str> {
    requests.iter().map(|saved| saved.name.as_str()).collect()
}

#[tokio::test]
async fn lists_the_requests_of_one_host_and_all_of_them_for_a_backup() {
    let sandbox = start().await;
    let backend = &sandbox.backend;
    for body in [
        json!({ "protocol": "gnmi", "profileId": "leaf-1", "name": "Counters", "request": { "operation": "subscribe" } }),
        json!({ "protocol": "gnmi", "profileId": "leaf-2", "name": "Neighbors", "request": { "operation": "get" } }),
        json!({ "protocol": "gnmi", "name": "System", "request": {} }),
        json!({ "protocol": "netconf", "name": "Running", "request": {} }),
    ] {
        backend.save_management_request(body).await.unwrap();
    }

    // One host sees its own and the shared ones of its protocol.
    let one = backend
        .management_requests(ManagementProtocol::Gnmi, Some("leaf-1".into()))
        .await
        .unwrap();
    assert_eq!(names(&one), ["Counters", "System"]);
    let all = backend.all_management_requests().await.unwrap();
    assert_eq!(names(&all), ["Counters", "Neighbors", "System", "Running"]);
    sandbox.stop().await;
}

#[tokio::test]
async fn puts_a_request_back_under_the_id_a_restore_gives() {
    let sandbox = start().await;
    let backend = &sandbox.backend;
    let saved = backend
        .save_management_request(json!({
            "id": "from-a-backup",
            "protocol": "netconf",
            "name": "Running",
            "request": { "operation": "get-config" },
        }))
        .await
        .unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.protocol, saved.name.as_str()),
        ("from-a-backup", ManagementProtocol::Netconf, "Running")
    );

    backend
        .save_management_request(json!({
            "id": "from-a-backup",
            "protocol": "netconf",
            "name": "Candidate",
            "request": { "operation": "get-config", "source": "candidate" },
        }))
        .await
        .unwrap();
    let all = backend.all_management_requests().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(
        (all[0].id.as_str(), all[0].name.as_str()),
        ("from-a-backup", "Candidate")
    );
    sandbox.stop().await;
}
