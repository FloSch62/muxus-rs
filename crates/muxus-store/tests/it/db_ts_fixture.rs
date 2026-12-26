//! Reads of a database the TypeScript build populated must return exactly
//! what the TypeScript `MuxusDatabase` returned for it (recorded in
//! `ts-populated.expected.json` by `fixtures/db/generate.mts`).

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use muxus_core::management::ManagementProtocol;
use muxus_store::Database;
use muxus_store::db::{EncryptedCredentialRecord, HostRef, PasswordManagerSourceRow};
use serde::Serialize;
use serde_json::{Map, Value, json};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/db")
        .join(name)
}

fn open_fixture(dir: &Path) -> Database {
    let compressed = std::fs::read(fixture("ts-populated.sqlite3.zst")).unwrap();
    let path = dir.join("muxus.sqlite3");
    std::fs::write(&path, zstd::decode_all(compressed.as_slice()).unwrap()).unwrap();
    Database::open(&path).unwrap()
}

fn expected() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture("ts-populated.expected.json")).unwrap())
        .unwrap()
}

fn value<T: Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap()
}

fn b64(bytes: &[u8]) -> Value {
    Value::from(STANDARD.encode(bytes))
}

fn credential(record: &EncryptedCredentialRecord) -> Value {
    let mut map = Map::new();
    map.insert("id".into(), json!(record.id));
    map.insert("provider".into(), json!(record.provider));
    map.insert("service".into(), json!(record.service));
    map.insert("account".into(), json!(record.account));
    if let Some(label) = &record.label {
        map.insert("label".into(), json!(label));
    }
    if let Some(username) = &record.username {
        map.insert("username".into(), json!(username));
    }
    map.insert("formatVersion".into(), json!(record.format_version));
    map.insert("nonce".into(), b64(&record.nonce));
    map.insert("ciphertext".into(), b64(&record.ciphertext));
    map.insert("authTag".into(), b64(&record.auth_tag));
    map.insert("createdAt".into(), json!(record.created_at));
    map.insert("updatedAt".into(), json!(record.updated_at));
    Value::Object(map)
}

#[test]
fn reads_match_the_typescript_database_layer() {
    let dir = tempfile::tempdir().unwrap();
    let db = open_fixture(dir.path());
    let expected = expected();
    let ids = &expected["ids"];
    let id = |key: &str| ids[key].as_str().unwrap().to_owned();
    let check = |key: &str, actual: Value| {
        assert_eq!(actual, expected[key], "{key} differs");
    };

    check("appliedMigrations", value(db.applied_migrations().unwrap()));
    let metadata: Map<String, Value> = db
        .open_ssh_metadata(&["production", "bastion", "new-name", "old-name", "missing"])
        .unwrap()
        .into_iter()
        .map(|(alias, metadata)| (alias, value(metadata)))
        .collect();
    check("openSshMetadata", Value::Object(metadata));
    // Every alias in one query, as the host list reads them.
    let all: Map<String, Value> = db
        .all_open_ssh_metadata()
        .unwrap()
        .into_iter()
        .map(|(alias, metadata)| (alias, value(metadata)))
        .collect();
    check("allOpenSshMetadata", Value::Object(all));
    check(
        "openSshHostName",
        value(db.open_ssh_host_name("production").unwrap()),
    );
    check(
        "openSshHostNamePlain",
        value(db.open_ssh_host_name("bastion").unwrap()),
    );
    check(
        "savedHostName",
        value(db.saved_host_name(&id("ssh")).unwrap()),
    );
    check(
        "savedHostNamePlain",
        value(db.saved_host_name(&id("telnet")).unwrap()),
    );
    check(
        "savedHostNameMissing",
        value(db.saved_host_name("missing").unwrap()),
    );
    check(
        "sharedSourceForSavedHost",
        value(db.shared_source_for_saved_host("shared-host-1").unwrap()),
    );
    check(
        "sharedSourceForOwnHost",
        value(db.shared_source_for_saved_host(&id("ssh")).unwrap()),
    );
    check(
        "groupForAlias",
        value(db.group_for_alias("production").unwrap()),
    );
    check(
        "groupForSavedHost",
        value(db.group_for_saved_host(&id("ssh")).unwrap()),
    );
    check(
        "sftpDisabledForAlias",
        value(db.sftp_disabled_for_alias("production").unwrap()),
    );
    check(
        "consoleCompatibilityForSavedHost",
        value(db.console_compatibility_for_saved_host(&id("ssh")).unwrap()),
    );
    check(
        "systemOpenSshForAlias",
        value(db.system_open_ssh_for_alias("production").unwrap()),
    );
    check(
        "systemOpenSshForSavedHost",
        value(db.system_open_ssh_for_saved_host(&id("ssh")).unwrap()),
    );
    check(
        "jumpFallbacksForAlias",
        value(db.jump_fallbacks_for_alias("production").unwrap()),
    );
    check(
        "sharedSessionSources",
        value(db.list_shared_session_sources().unwrap()),
    );
    check(
        "sharedSessionSource",
        value(db.shared_session_source(&id("sharedSource")).unwrap()),
    );
    check(
        "sharedSessionSourceMissing",
        value(db.shared_session_source("missing").unwrap()),
    );
    let source = |row: &PasswordManagerSourceRow| {
        json!({
            "id": row.id,
            "kind": row.kind,
            "name": row.name,
            "config": row.config,
            "createdAt": row.created_at,
            "updatedAt": row.updated_at,
        })
    };
    check(
        "passwordManagerSources",
        Value::Array(
            db.list_password_manager_sources()
                .unwrap()
                .iter()
                .map(source)
                .collect(),
        ),
    );
    check(
        "passwordManagerSource",
        value(
            db.password_manager_source(&id("bitwarden"))
                .unwrap()
                .as_ref()
                .map(source),
        ),
    );
    check(
        "passwordManagerSourceRemoved",
        value(
            db.password_manager_source(&id("pass"))
                .unwrap()
                .as_ref()
                .map(source),
        ),
    );
    check(
        "passwordRefForAlias",
        value(db.password_ref_for_alias("production").unwrap()),
    );
    check(
        "passwordRefForAliasUnlinked",
        value(db.password_ref_for_alias("bastion").unwrap()),
    );
    check(
        "passwordRefForSavedHost",
        value(db.password_ref_for_saved_host(&id("rdp")).unwrap()),
    );
    check(
        "passwordRefForSavedHostMissing",
        value(db.password_ref_for_saved_host("missing").unwrap()),
    );
    check(
        "hostAntiIdleAlias",
        value(db.host_anti_idle(HostRef::Alias("production")).unwrap()),
    );
    check(
        "hostAntiIdleSaved",
        value(
            db.host_anti_idle(HostRef::ProfileId(&id("telnet")))
                .unwrap(),
        ),
    );
    // `hostInputKeys` leaves out the keys a host does not set.
    let input_keys = |host: HostRef<'_>| {
        let (backspace_key, enter_key) = db.host_input_keys(host).unwrap();
        let mut keys = Map::new();
        if let Some(key) = backspace_key {
            keys.insert("backspaceKey".into(), value(key));
        }
        if let Some(key) = enter_key {
            keys.insert("enterKey".into(), value(key));
        }
        Value::Object(keys)
    };
    check(
        "hostInputKeysAlias",
        input_keys(HostRef::Alias("production")),
    );
    check(
        "hostInputKeysSaved",
        input_keys(HostRef::ProfileId(&id("telnet"))),
    );
    check(
        "hostInputKeysMissing",
        input_keys(HostRef::Alias("missing")),
    );
    check("scripts", value(db.list_scripts().unwrap()));
    check("savedHosts", value(db.list_saved_host_profiles().unwrap()));
    check(
        "savedHost",
        value(db.saved_host_profile(&id("vnc")).unwrap()),
    );
    check(
        "workspaceSummaries",
        value(db.list_workspace_summaries().unwrap()),
    );
    check("workspaces", value(db.list_workspaces().unwrap()));
    check("latestWorkspace", value(db.latest_workspace().unwrap()));
    check("startupWorkspace", value(db.startup_workspace().unwrap()));
    check("snapshot", value(db.terminal_snapshot("tab-1").unwrap()));
    check("tunnels", value(db.list_tunnels().unwrap()));
    check("tunnel", value(db.tunnel("tunnel-socks").unwrap()));
    check(
        "policyExact",
        value(db.session_logging_policy("ssh:production").unwrap()),
    );
    check(
        "policyInherited",
        value(db.session_logging_policy("ssh:other").unwrap()),
    );
    check(
        "policyDefaults",
        value(db.session_logging_policy("*").unwrap()),
    );
    check(
        "historySettings",
        value(db.session_history_settings().unwrap()),
    );
    check(
        "logFileSettings",
        value(db.session_log_file_settings().unwrap()),
    );
    check("folders", value(db.list_folder_settings().unwrap()));
    check(
        "folder",
        value(db.folder_settings_for_path("work/eu").unwrap()),
    );
    check(
        "hostLoginSequenceAlias",
        value(
            db.host_login_sequence(HostRef::Alias("production"))
                .unwrap(),
        ),
    );
    check(
        "hostLoginSequenceSaved",
        value(
            db.host_login_sequence(HostRef::ProfileId(&id("ssh")))
                .unwrap(),
        ),
    );

    let vault = db.password_vault_config().unwrap().unwrap();
    let config = &vault.config;
    check(
        "vaultConfig",
        json!({
            "formatVersion": config.format_version,
            "vaultId": config.vault_id,
            "unlockPolicy": config.unlock_policy,
            "kdfAlgorithm": config.kdf_algorithm,
            "kdfSalt": b64(&config.kdf_salt),
            "kdfCost": config.kdf_cost,
            "kdfBlockSize": config.kdf_block_size,
            "kdfParallelism": config.kdf_parallelism,
            "masterKeyNonce": b64(&config.master_key_nonce),
            "masterKeyCiphertext": b64(&config.master_key_ciphertext),
            "masterKeyTag": b64(&config.master_key_tag),
            "keyCheck": b64(config.key_check.as_deref().unwrap()),
            "createdAt": vault.created_at,
            "updatedAt": vault.updated_at,
        }),
    );
    let ssh_passwords = db
        .list_encrypted_credentials("muxus-master-vault", "muxus/ssh-password/v1")
        .unwrap();
    check(
        "sshPasswords",
        Value::Array(ssh_passwords.iter().map(credential).collect()),
    );
    let secrets = db
        .list_encrypted_credentials("muxus-master-vault", "muxus/named-secret/v1")
        .unwrap();
    check(
        "namedSecrets",
        Value::Array(secrets.iter().map(credential).collect()),
    );
    check(
        "pendingCleanup",
        value(db.pending_password_vault_key_cleanup().unwrap()),
    );
    check(
        "desktopIdentity",
        value(
            db.trusted_desktop_identity("win-build", 3389, "ssh:bastion")
                .unwrap(),
        ),
    );
    check(
        "managementRequests",
        value(
            db.list_management_requests(ManagementProtocol::Gnmi, Some(&id("gnmi")))
                .unwrap(),
        ),
    );
    check(
        "managementShared",
        value(
            db.list_management_requests(ManagementProtocol::Gnmi, None)
                .unwrap(),
        ),
    );
    check(
        "managementAll",
        value(db.list_all_management_requests().unwrap()),
    );
}

/// The list the TypeScript build applied to the fixture's link (`generate.mts`).
fn fixture_list() -> Vec<muxus_core::api::SharedSessionHost> {
    serde_json::from_value(json!([
        {
            "id": "shared-host-1", "name": "leaf1",
            "profile": {
                "kind": "ssh", "target": "leaf1.lab", "useConfig": false, "user": "admin",
                "port": 2222, "proxyJump": ["bastion"],
            },
            "group": "Lab/Shared/Fabric", "color": "#3b82f6", "icon": "router",
        },
        {
            "id": "shared-host-2", "name": "console",
            "profile": { "kind": "telnet", "host": "console.lab", "port": 2001 },
            "group": "Lab/Shared",
        },
        {
            "id": "shared-host-3", "name": "jump",
            "profile": { "kind": "ssh", "target": "jump.lab", "useConfig": false },
            "group": "Elsewhere",
        },
    ]))
    .unwrap()
}

#[test]
fn a_list_the_typescript_build_applied_reads_as_unchanged() {
    // What the list last said about each host is compared as text, so both builds have to
    // write it the same way, or every check would look like a change.
    let dir = tempfile::tempdir().unwrap();
    let db = open_fixture(dir.path());
    let link = expected()["ids"]["sharedSource"]
        .as_str()
        .unwrap()
        .to_owned();
    let now = chrono::DateTime::parse_from_rfc3339("2026-08-01T08:00:00Z")
        .unwrap()
        .to_utc();
    let counts = db
        .apply_shared_sessions(&link, &fixture_list(), now)
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            counts.unchanged,
            counts.added,
            counts.updated,
            counts.removed
        ),
        (3, 0, 0, 0)
    );
    let source = db.shared_session_source(&link).unwrap().unwrap();
    assert_eq!(
        source.last_synced_at.as_deref(),
        Some("2026-08-01T08:00:00.000Z")
    );
    assert_eq!(source.host_count, 3);
}

/// Every JSON metadata column of a host, in one string per row.
const METADATA_JSON_SQL: &str = "SELECT COALESCE(keyword_highlights_json, '') || COALESCE(login_sequence_json, '') \
     || COALESCE(paste_prompt_wait_json, '') || COALESCE(anti_idle_json, '') \
     || COALESCE(proxy_jump_fallbacks_json, '') || COALESCE(password_ref_json, '') \
     || COALESCE(shared_entry_json, '') FROM connection_profiles ORDER BY id";

#[test]
fn stored_json_columns_round_trip_byte_for_byte() {
    // Re-saving what the TypeScript stored must write the very same JSON text.
    let dir = tempfile::tempdir().unwrap();
    let db = open_fixture(dir.path());
    let raw = |sql: &str| -> Vec<String> {
        let conn = rusqlite::Connection::open(dir.path().join("muxus.sqlite3")).unwrap();
        let mut statement = conn.prepare(sql).unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let configs_before = raw(
        "SELECT native_config_json FROM connection_profiles WHERE kind <> 'openssh' ORDER BY id",
    );
    let layouts_before =
        raw("SELECT layout_json || multi_exec_groups_json FROM workspaces ORDER BY id");
    let metadata_before = raw(METADATA_JSON_SQL);
    let tunnels_before = raw("SELECT COALESCE(ssh_options_json, '') FROM tunnels ORDER BY id");
    let folders_before = raw(
        "SELECT auth_json || COALESCE(login_sequence_json, '') FROM folder_settings ORDER BY id",
    );

    for host in db.list_saved_host_profiles().unwrap() {
        let input = muxus_core::api::SavedHostProfileInput {
            id: Some(host.id.clone()),
            name: host.name.clone(),
            profile: host.profile,
        };
        db.save_saved_host_profile(&input).unwrap();
        let patch = muxus_core::api::OpenSshMetadataPatch {
            keyword_highlights: host.metadata.keyword_highlights.into(),
            login_sequence: host.metadata.login_sequence.into(),
            paste_prompt_wait: host.metadata.paste_prompt_wait.into(),
            anti_idle: host.metadata.anti_idle.into(),
            password_ref: host.metadata.password_ref.into(),
            ..Default::default()
        };
        db.update_saved_host_metadata(&host.id, &patch).unwrap();
    }
    for (alias, metadata) in db
        .open_ssh_metadata(&["production", "bastion", "new-name"])
        .unwrap()
    {
        let patch = muxus_core::api::OpenSshMetadataPatch {
            keyword_highlights: metadata.keyword_highlights.into(),
            login_sequence: metadata.login_sequence.into(),
            paste_prompt_wait: metadata.paste_prompt_wait.into(),
            anti_idle: metadata.anti_idle.into(),
            proxy_jump_fallbacks: metadata.proxy_jump_fallbacks.into(),
            password_ref: metadata.password_ref.into(),
            ..Default::default()
        };
        db.update_open_ssh_metadata(&alias, &patch).unwrap();
    }
    for workspace in db.list_workspaces().unwrap() {
        // Through the typed layout, the way the app saves.
        let record = workspace.to_record().unwrap();
        let input = muxus_store::db::WorkspaceInput::new(
            Some(record.id.clone()),
            record.name.clone(),
            &record.layout,
            record.multi_exec_groups.clone(),
        )
        .unwrap();
        db.save_workspace(&input, true).unwrap();
    }
    for tunnel in db.list_tunnels().unwrap() {
        let input = muxus_core::api::TunnelInput {
            id: Some(tunnel.id),
            name: tunnel.name,
            target: tunnel.target,
            ssh_options: tunnel.ssh_options,
            kind: tunnel.kind,
            bind_port: tunnel.bind_port,
            target_host: tunnel.target_host,
            target_port: tunnel.target_port,
            auto_start: Some(tunnel.auto_start),
            auto_reconnect: Some(tunnel.auto_reconnect),
        };
        db.save_tunnel(&input).unwrap();
    }
    for folder in db.list_folder_settings().unwrap() {
        db.upsert_folder_settings(&folder.path, &folder.auth)
            .unwrap();
        db.set_folder_login_sequence(&folder.id, folder.login_sequence.as_ref())
            .unwrap();
    }

    assert_eq!(
        raw(
            "SELECT native_config_json FROM connection_profiles WHERE kind <> 'openssh' ORDER BY id"
        ),
        configs_before
    );
    assert_eq!(
        raw("SELECT layout_json || multi_exec_groups_json FROM workspaces ORDER BY id"),
        layouts_before
    );
    assert_eq!(raw(METADATA_JSON_SQL), metadata_before);
    assert_eq!(
        raw("SELECT COALESCE(ssh_options_json, '') FROM tunnels ORDER BY id"),
        tunnels_before
    );
    assert_eq!(
        raw(
            "SELECT auth_json || COALESCE(login_sequence_json, '') FROM folder_settings ORDER BY id"
        ),
        folders_before
    );
}
