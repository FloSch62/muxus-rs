//! Port of tests/unit/server/connection-algorithms.test.ts: legacy algorithm negotiation against
//! a server restricted to what old console servers and switches speak.

use std::borrow::Cow;

use russh::keys::{Algorithm, PrivateKey};
use russh::{Preferred, cipher, kex, mac};

use super::*;
use crate::connection::profile::SshProfile;
use crate::testing::server::{ServerSpec, start};

const PASSWORD: &str = "secret";

/// An sshd stand-in for an old console server: ssh-rsa host key only, and a handshake restricted
/// to the legacy algorithms modern clients disable by default.
fn legacy_spec(
    kex: &'static [kex::Name],
    ciphers: &'static [cipher::Name],
    macs: &'static [mac::Name],
) -> ServerSpec {
    let mut spec = ServerSpec::new()
        .password(PASSWORD)
        .methods(&[russh::MethodKind::Password]);
    spec.host_key = PrivateKey::from_openssh(crate::testing::keys::RSA_HOST_KEY).unwrap();
    spec.preferred = Preferred {
        kex: Cow::Borrowed(kex),
        key: Cow::Borrowed(&[Algorithm::Rsa { hash: None }]),
        cipher: Cow::Borrowed(ciphers),
        mac: Cow::Borrowed(macs),
        ..Preferred::default()
    };
    spec
}

fn config(sandbox: &Sandbox, port: u16, algorithm_lines: &[&str]) {
    let port_line = format!("  Port {port}");
    let mut lines = vec![
        "Host console",
        "  HostName 127.0.0.1",
        "  User tester",
        &port_line,
        "  PubkeyAuthentication no",
        "  StrictHostKeyChecking accept-new",
    ];
    lines.extend_from_slice(algorithm_lines);
    sandbox.write_config(&lines);
}

const GROUP14_SHA1: &[kex::Name] = &[kex::DH_G14_SHA1, kex::EXTENSION_SUPPORT_AS_SERVER];
const AES128_CBC: &[cipher::Name] = &[cipher::AES_128_CBC];
const SHA2_MACS: &[mac::Name] = &[mac::HMAC_SHA256, mac::HMAC_SHA1];

#[tokio::test]
async fn fails_against_a_legacy_only_server_when_the_config_sets_no_algorithms() {
    let server = start(legacy_spec(GROUP14_SHA1, AES128_CBC, SHA2_MACS)).await;
    let sandbox = Sandbox::new();
    config(&sandbox, server.port(), &[]);
    let err = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("no matching key exchange algorithm"), "{err}");
    assert!(
        err.contains("KexAlgorithms/Ciphers/HostKeyAlgorithms lines to this host's ssh config"),
        "{err}"
    );
}

/// A host saved in Muxus app data, as the database hands it to the dialer.
fn saved_console(port: u16, f: impl FnOnce(&mut SshProfile)) -> SshProfile {
    let mut profile = SshProfile {
        profile_id: Some("saved-console".into()),
        use_config: Some(false),
        user: Some("tester".into()),
        port: Some(port),
        password_only: Some(true),
        strict_host_key_checking: Some(muxus_core::protocol::StrictHostKeyChecking::AcceptNew),
        ..SshProfile::new("127.0.0.1")
    };
    f(&mut profile);
    profile
}

/// What a tab sends for a saved host: its ID, and stale fields the manager replaces.
fn saved_console_tab() -> SshProfile {
    SshProfile {
        profile_id: Some("saved-console".into()),
        use_config: Some(false),
        ..SshProfile::new("stale.example.test")
    }
}

fn manager_with_saved(sandbox: &Sandbox, saved: SshProfile) -> SshConnectionManager {
    let mut options = sandbox.options();
    options.saved_ssh_profile = Some(std::sync::Arc::new(move |id: &str| {
        (saved.profile_id.as_deref() == Some(id)).then(|| saved.clone())
    }));
    SshConnectionManager::new(options)
}

#[tokio::test]
async fn points_a_saved_host_without_the_legacy_algorithms_to_its_own_advanced_section() {
    let server = start(legacy_spec(GROUP14_SHA1, AES128_CBC, SHA2_MACS)).await;
    let sandbox = Sandbox::new();
    config(&sandbox, server.port(), &[]);
    let manager = manager_with_saved(&sandbox, saved_console(server.port(), |_| {}));
    let err = manager
        .connect_shell(
            &saved_console_tab(),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.ends_with(&format!(
            "no matching key exchange algorithm — if 127.0.0.1:{} only speaks legacy algorithms, set KexAlgorithms/Ciphers/HostKeyAlgorithms for this host (Advanced → Algorithms in the host editor)",
            server.port()
        )),
        "{err}"
    );
}

#[tokio::test]
async fn connects_a_saved_host_that_lists_the_legacy_algorithms() {
    // Added to the defaults, as the TypeScript test does, and as the only cipher.
    for ciphers in ["+aes128-cbc", "aes128-cbc"] {
        let server = start(legacy_spec(GROUP14_SHA1, AES128_CBC, SHA2_MACS)).await;
        let sandbox = Sandbox::new();
        config(&sandbox, server.port(), &[]);
        let manager = manager_with_saved(
            &sandbox,
            saved_console(server.port(), |p| {
                p.kex_algorithms = Some("+diffie-hellman-group14-sha1".into());
                p.ciphers = Some(ciphers.into());
            }),
        );
        let mut shell = manager
            .connect_shell(
                &saved_console_tab(),
                TestIo::accepting(PASSWORD),
                80,
                24,
                "xterm-256color",
                None,
                None,
            )
            .await
            .unwrap();
        assert!(
            read_until(&mut shell.channel, "shell ok")
                .await
                .contains("shell ok")
        );
        assert_eq!(
            shell.summary.kex.as_deref(),
            Some("diffie-hellman-group14-sha1")
        );
        assert_eq!(shell.summary.cipher.as_deref(), Some("aes128-cbc"));
    }
}

#[tokio::test]
async fn connects_once_the_config_lists_the_legacy_algorithms() {
    let server = start(legacy_spec(GROUP14_SHA1, AES128_CBC, SHA2_MACS)).await;
    let sandbox = Sandbox::new();
    config(
        &sandbox,
        server.port(),
        &[
            "  Ciphers aes128-cbc",
            "  KexAlgorithms +diffie-hellman-group14-sha1,diffie-hellman-group-exchange-sha1",
            "  HostKeyAlgorithms +ssh-rsa",
        ],
    );
    let mut shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        read_until(&mut shell.channel, "shell ok")
            .await
            .contains("shell ok")
    );
    assert_eq!(
        shell.summary.kex.as_deref(),
        Some("diffie-hellman-group14-sha1")
    );
    assert_eq!(shell.summary.cipher.as_deref(), Some("aes128-cbc"));
}

#[tokio::test]
async fn connects_to_a_device_that_only_speaks_diffie_hellman_group1_sha1() {
    // Cisco IOS 12.2 switches offer nothing newer than these.
    const GROUP1: &[kex::Name] = &[kex::DH_G1_SHA1, kex::EXTENSION_SUPPORT_AS_SERVER];
    const AES256_CBC: &[cipher::Name] = &[cipher::AES_256_CBC];
    const SHA1: &[mac::Name] = &[mac::HMAC_SHA1];
    let server = start(legacy_spec(GROUP1, AES256_CBC, SHA1)).await;
    let sandbox = Sandbox::new();
    config(
        &sandbox,
        server.port(),
        &[
            "  KexAlgorithms diffie-hellman-group1-sha1",
            "  HostKeyAlgorithms ssh-rsa",
            "  Ciphers aes256-cbc",
            "  MACs hmac-sha1",
        ],
    );
    let mut shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        read_until(&mut shell.channel, "shell ok")
            .await
            .contains("shell ok")
    );
    assert_eq!(
        shell.summary.kex.as_deref(),
        Some("diffie-hellman-group1-sha1")
    );
}

/// A server whose only key exchange is `kex`, otherwise modern.
fn kex_only_spec(kex: &'static [kex::Name]) -> ServerSpec {
    let mut spec = ServerSpec::new()
        .password(PASSWORD)
        .methods(&[russh::MethodKind::Password]);
    spec.preferred = Preferred {
        kex: Cow::Borrowed(kex),
        ..Preferred::default()
    };
    spec
}

async fn connected_kex(
    server_kex: &'static [kex::Name],
    algorithm_lines: &[&str],
) -> Option<String> {
    let server = start(kex_only_spec(server_kex)).await;
    let sandbox = Sandbox::new();
    config(&sandbox, server.port(), algorithm_lines);
    let mut shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        read_until(&mut shell.channel, "shell ok")
            .await
            .contains("shell ok")
    );
    shell.summary.kex
}

#[tokio::test]
async fn offers_sntrup761_to_a_server_without_ml_kem_unasked() {
    // OpenSSH before 9.9: sntrup761x25519 is its only post-quantum exchange.
    const SNTRUP: &[kex::Name] = &[
        kex::SNTRUP761X25519_SHA512_OPENSSH,
        kex::EXTENSION_SUPPORT_AS_SERVER,
    ];
    assert_eq!(
        connected_kex(SNTRUP, &[]).await.as_deref(),
        Some("sntrup761x25519-sha512@openssh.com")
    );
}

#[tokio::test]
async fn offers_the_nist_ml_kem_hybrids_only_when_a_host_asks() {
    const NIST: &[kex::Name] = &[
        kex::MLKEM768NISTP256_SHA256,
        kex::EXTENSION_SUPPORT_AS_SERVER,
    ];
    let server = start(kex_only_spec(NIST)).await;
    let sandbox = Sandbox::new();
    config(&sandbox, server.port(), &[]);
    assert!(
        sandbox
            .manager()
            .connect_shell(
                &SshProfile::new("console"),
                TestIo::accepting(PASSWORD),
                80,
                24,
                "xterm-256color",
                None,
                None,
            )
            .await
            .is_err()
    );
    assert_eq!(
        connected_kex(NIST, &["  KexAlgorithms +mlkem768nistp256-sha256"])
            .await
            .as_deref(),
        Some("mlkem768nistp256-sha256")
    );
}

#[tokio::test]
async fn negotiates_3des_cbc_for_the_oldest_gear() {
    const TRIPLE_DES: &[cipher::Name] = &[cipher::TRIPLE_DES_CBC];
    let server = start(legacy_spec(GROUP14_SHA1, TRIPLE_DES, SHA2_MACS)).await;
    let sandbox = Sandbox::new();
    config(
        &sandbox,
        server.port(),
        &[
            "  Ciphers 3des-cbc",
            "  KexAlgorithms diffie-hellman-group14-sha1",
            "  HostKeyAlgorithms ssh-rsa",
        ],
    );
    let shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            TestIo::accepting(PASSWORD),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(shell.summary.cipher.as_deref(), Some("3des-cbc"));
}

#[tokio::test]
async fn reports_config_algorithms_the_engine_cannot_offer() {
    let server = start(ServerSpec::new().password(PASSWORD)).await;
    let sandbox = Sandbox::new();
    config(
        &sandbox,
        server.port(),
        &["  MACs +umac-128-etm@openssh.com"],
    );
    let io = TestIo::accepting(PASSWORD);
    let _shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            io.clone(),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    assert!(
        io.statuses()
            .iter()
            .any(|s| s.contains("MACs: skipping umac-128-etm@openssh.com"))
    );
}

#[tokio::test]
async fn asks_for_the_host_key_type_known_hosts_already_holds() {
    let ecdsa = PrivateKey::random(
        &mut russh::keys::key::safe_rng(),
        Algorithm::Ecdsa {
            curve: russh::keys::EcdsaCurve::NistP256,
        },
    )
    .unwrap();
    // The server holds an ed25519 key too, the type asked for first by default.
    let mut spec = ServerSpec::new().password(PASSWORD);
    spec.extra_host_keys = vec![ecdsa.clone()];
    let server = start(spec).await;
    let sandbox = Sandbox::new();
    config(&sandbox, server.port(), &[]);
    let recorded = format!(
        "[127.0.0.1]:{} {}\n",
        server.port(),
        ecdsa.public_key().to_openssh().unwrap()
    );
    std::fs::create_dir_all(sandbox.known_hosts.parent().unwrap()).unwrap();
    std::fs::write(&sandbox.known_hosts, &recorded).unwrap();
    let io = TestIo::accepting(PASSWORD);
    let _shell = sandbox
        .manager()
        .connect_shell(
            &SshProfile::new("console"),
            io.clone(),
            80,
            24,
            "xterm-256color",
            None,
            None,
        )
        .await
        .unwrap();
    // The recorded key verified: no question, and accept-new recorded no second key.
    assert!(io.host_keys.lock().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(&sandbox.known_hosts).unwrap(),
        recorded
    );
}
