//! Saved SSH hosts keep the algorithm lists Muxus 0.16 stores with them
//! (`server/profile-routes.test.ts`, the algorithm case).

use muxus_core::api::SavedHostProfileInput;
use muxus_core::protocol::{SavedHostSessionProfile, SshProfile};
use muxus_store::Database;
use rusqlite::Connection;
use serde_json::{Value, json};

fn with_algorithms(profile: SshProfile) -> SshProfile {
    SshProfile {
        kex_algorithms: Some("+diffie-hellman-group14-sha1".into()),
        host_key_algorithms: Some("+ssh-rsa".into()),
        ciphers: Some("^aes128-ctr".into()),
        macs: Some("-hmac-sha2-512".into()),
        ..profile
    }
}

fn stored_config(path: &std::path::Path, id: &str) -> Value {
    let conn = Connection::open(path).unwrap();
    let text: String = conn
        .query_row(
            "SELECT native_config_json FROM connection_profiles WHERE id = ?",
            [id],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_saved_host_keeps_its_algorithm_lists_through_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("muxus.db");
    let db = Database::open(&path).unwrap();
    let profile = with_algorithms(SshProfile {
        use_config: Some(false),
        ..SshProfile::new("route-server.example.test")
    });
    db.save_saved_host_profile(&SavedHostProfileInput {
        id: Some("route-server".into()),
        name: "Route server".into(),
        profile: SavedHostSessionProfile::Ssh(profile.clone()),
    })
    .unwrap();
    assert_eq!(
        stored_config(&path, "route-server"),
        json!({
            "target": "route-server.example.test",
            "useConfig": false,
            "kexAlgorithms": "+diffie-hellman-group14-sha1",
            "hostKeyAlgorithms": "+ssh-rsa",
            "ciphers": "^aes128-ctr",
            "macs": "-hmac-sha2-512",
        })
    );

    // An edit of something else in this app writes the lists back unchanged.
    let listed = db.list_saved_host_profiles().unwrap();
    let SavedHostSessionProfile::Ssh(read) = &listed[0].profile else {
        panic!("expected an SSH host");
    };
    assert_eq!(read.kex_algorithms, profile.kex_algorithms);
    let edited = SshProfile {
        user: Some("admin".into()),
        ..read.clone()
    };
    db.save_saved_host_profile(&SavedHostProfileInput {
        id: Some("route-server".into()),
        name: "Route server (edge)".into(),
        profile: SavedHostSessionProfile::Ssh(edited),
    })
    .unwrap();
    let config = stored_config(&path, "route-server");
    for (key, value) in [
        ("kexAlgorithms", "+diffie-hellman-group14-sha1"),
        ("hostKeyAlgorithms", "+ssh-rsa"),
        ("ciphers", "^aes128-ctr"),
        ("macs", "-hmac-sha2-512"),
        ("user", "admin"),
    ] {
        assert_eq!(config[key], json!(value), "{key}");
    }
}

#[test]
fn a_host_saved_by_electron_reads_with_its_algorithm_lists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("muxus.db");
    let db = Database::open(&path).unwrap();
    db.save_saved_host_profile(&SavedHostProfileInput {
        id: Some("route-server".into()),
        name: "Route server".into(),
        profile: SavedHostSessionProfile::Ssh(SshProfile {
            use_config: Some(false),
            ..SshProfile::new("route-server.example.test")
        }),
    })
    .unwrap();
    let electron = r#"{"target":"route-server.example.test","useConfig":false,"strictHostKeyChecking":"yes","kexAlgorithms":"+diffie-hellman-group14-sha1","hostKeyAlgorithms":"+ssh-rsa","ciphers":"^aes128-ctr","macs":"-hmac-sha2-512"}"#;
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE connection_profiles SET native_config_json = ? WHERE id = 'route-server'",
            [electron],
        )
        .unwrap();

    let listed = db.list_saved_host_profiles().unwrap();
    let SavedHostSessionProfile::Ssh(read) = &listed[0].profile else {
        panic!("expected an SSH host");
    };
    assert_eq!(
        read,
        &with_algorithms(SshProfile {
            profile_id: Some("route-server".into()),
            use_config: Some(false),
            strict_host_key_checking: read.strict_host_key_checking,
            ..SshProfile::new("route-server.example.test")
        })
    );
    db.save_saved_host_profile(&SavedHostProfileInput {
        id: Some("route-server".into()),
        name: "Route server".into(),
        profile: listed[0].profile.clone(),
    })
    .unwrap();
    let conn = Connection::open(&path).unwrap();
    let text: String = conn
        .query_row(
            "SELECT native_config_json FROM connection_profiles WHERE id = 'route-server'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(text, electron);
}
