//! Translate the ssh_config algorithm lists (Ciphers, KexAlgorithms, HostKeyAlgorithms, MACs)
//! into the lists a connection offers.
//!
//! OpenSSH list syntax: a leading `+` appends to the default set, `^` moves to its head, `-`
//! removes from it, and a bare list replaces it entirely. Entries may be `*`/`?` patterns; they
//! expand against the supported table.
//!
//! The config file is usually shared with OpenSSH, which implements algorithms the SSH engine
//! lacks (umac, ...). Such entries are dropped and reported instead of failing the dial: an
//! extra algorithm OpenSSH would offer must not break a host Muxus could otherwise reach.
//!
//! The tables are the ones of Muxus's SSH engine (`engine/src/algorithms.rs`): the defaults
//! lead with the post-quantum hybrid key exchanges and keep what old network gear needs
//! (ECDH-NIST, SHA-1 MACs, ssh-rsa). The legacy key exchanges, CBC and 3DES ciphers and
//! ssh-dss stay available on request, as do the ML-KEM hybrids on the NIST curves.

use std::borrow::Cow;

use russh::keys::{Algorithm, EcdsaCurve, HashAlg};
use russh::{Preferred, cipher, compression, kex, mac};

use crate::config::glob_match;

/// Key exchange the client offers when the config says nothing.
pub const DEFAULT_KEX: &[&str] = &[
    "mlkem768x25519-sha256",
    // The post-quantum exchange of OpenSSH servers older than 9.9, which have no ML-KEM.
    "sntrup761x25519-sha512",
    "sntrup761x25519-sha512@openssh.com",
    "curve25519-sha256",
    "curve25519-sha256@libssh.org",
    "ecdh-sha2-nistp256",
    "ecdh-sha2-nistp384",
    "ecdh-sha2-nistp521",
    "diffie-hellman-group-exchange-sha256",
    "diffie-hellman-group14-sha256",
    "diffie-hellman-group15-sha512",
    "diffie-hellman-group16-sha512",
    "diffie-hellman-group17-sha512",
    "diffie-hellman-group18-sha512",
];

/// Post-quantum hybrids few servers have yet: not offered unless a host asks for them.
const EXTRA_KEX: &[&str] = &["mlkem768nistp256-sha256", "mlkem1024nistp384-sha384"];

/// Legacy key exchange available on request (old switches and console servers).
const LEGACY_KEX: &[&str] = &[
    "diffie-hellman-group-exchange-sha1",
    "diffie-hellman-group14-sha1",
    "diffie-hellman-group1-sha1",
];

pub const DEFAULT_SERVER_HOST_KEY: &[&str] = &[
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "rsa-sha2-512", // RFC 8332
    "rsa-sha2-256", // RFC 8332
    "ssh-rsa",
];

const LEGACY_SERVER_HOST_KEY: &[&str] = &["ssh-dss"];

pub const DEFAULT_CIPHER: &[&str] = &[
    "aes128-gcm@openssh.com",
    "aes256-gcm@openssh.com",
    "aes128-ctr",
    "aes192-ctr",
    "aes256-ctr",
    "chacha20-poly1305@openssh.com",
];

const LEGACY_CIPHER: &[&str] = &["aes256-cbc", "aes192-cbc", "aes128-cbc", "3des-cbc"];

pub const DEFAULT_MAC: &[&str] = &[
    "hmac-sha2-256-etm@openssh.com",
    "hmac-sha2-512-etm@openssh.com",
    "hmac-sha1-etm@openssh.com",
    "hmac-sha2-256",
    "hmac-sha2-512",
    "hmac-sha1",
];

/// Compression when the config sets nothing.
const DEFAULT_COMPRESSION: &[&str] = &["none", "zlib@openssh.com", "zlib"];

/// One algorithm category of ssh_config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    Ciphers,
    KexAlgorithms,
    HostKeyAlgorithms,
    Macs,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::Ciphers,
        Category::KexAlgorithms,
        Category::HostKeyAlgorithms,
        Category::Macs,
    ];

    /// The ssh_config keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Category::Ciphers => "Ciphers",
            Category::KexAlgorithms => "KexAlgorithms",
            Category::HostKeyAlgorithms => "HostKeyAlgorithms",
            Category::Macs => "MACs",
        }
    }

    /// The names offered when the config says nothing.
    pub fn defaults(self) -> &'static [&'static str] {
        match self {
            Category::Ciphers => DEFAULT_CIPHER,
            Category::KexAlgorithms => DEFAULT_KEX,
            Category::HostKeyAlgorithms => DEFAULT_SERVER_HOST_KEY,
            Category::Macs => DEFAULT_MAC,
        }
    }

    /// Every name the engine can negotiate, defaults first.
    pub fn supported(self) -> Vec<&'static str> {
        let on_request: &[&[&str]] = match self {
            Category::Ciphers => &[LEGACY_CIPHER],
            Category::KexAlgorithms => &[EXTRA_KEX, LEGACY_KEX],
            Category::HostKeyAlgorithms => &[LEGACY_SERVER_HOST_KEY],
            Category::Macs => &[],
        };
        self.defaults()
            .iter()
            .chain(on_request.iter().flat_map(|names| names.iter()))
            .copied()
            .collect()
    }
}

/// Per-keyword algorithm names the engine can negotiate (edit-time validation).
pub fn supported_algorithms() -> Vec<(&'static str, Vec<&'static str>)> {
    Category::ALL
        .iter()
        .map(|c| (c.keyword(), c.supported()))
        .collect()
}

/// The lists a connection offers; an absent category keeps the engine's default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionAlgorithms {
    pub kex: Option<Vec<String>>,
    pub host_key: Option<Vec<String>>,
    pub cipher: Option<Vec<String>>,
    pub mac: Option<Vec<String>>,
    pub compression: Option<Vec<String>>,
    /// User-facing notices about config entries that had to be skipped.
    pub notes: Vec<String>,
}

fn names<'a>(requested: &'a Option<Vec<String>>, defaults: &'a [&'a str]) -> Vec<&'a str> {
    match requested {
        Some(list) => list.iter().map(String::as_str).collect(),
        None => defaults.to_vec(),
    }
}

impl ConnectionAlgorithms {
    /// Whether the config asked for nothing that changes the defaults.
    pub fn is_default(&self) -> bool {
        self.cipher.is_none()
            && self.kex.is_none()
            && self.host_key.is_none()
            && self.mac.is_none()
            && self.compression.is_none()
    }

    /// The negotiation lists for the client. Names the engine does not know are left out; the
    /// user has already been told about them.
    pub fn preferred(&self) -> Preferred {
        let mut kex: Vec<kex::Name> = names(&self.kex, DEFAULT_KEX)
            .into_iter()
            .filter_map(|n| kex::Name::try_from(n).ok())
            .collect();
        // Markers every client list carries: RFC 8308 extension info and OpenSSH's strict kex.
        kex.push(kex::EXTENSION_SUPPORT_AS_CLIENT);
        kex.push(kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT);
        Preferred {
            kex: Cow::Owned(kex),
            key: Cow::Owned(
                names(&self.host_key, DEFAULT_SERVER_HOST_KEY)
                    .into_iter()
                    .filter_map(host_key_algorithm)
                    .collect(),
            ),
            host_key_certificates: Cow::Borrowed(&[]),
            cipher: Cow::Owned(
                names(&self.cipher, DEFAULT_CIPHER)
                    .into_iter()
                    .filter_map(|n| cipher::Name::try_from(n).ok())
                    .collect(),
            ),
            mac: Cow::Owned(
                names(&self.mac, DEFAULT_MAC)
                    .into_iter()
                    .filter_map(|n| mac::Name::try_from(n).ok())
                    .collect(),
            ),
            compression: Cow::Owned(
                names(&self.compression, DEFAULT_COMPRESSION)
                    .into_iter()
                    .filter_map(|n| compression::Name::try_from(n).ok())
                    .collect(),
            ),
        }
    }
}

/// The host key algorithm for one wire name.
pub fn host_key_algorithm(name: &str) -> Option<Algorithm> {
    Some(match name {
        "ssh-ed25519" => Algorithm::Ed25519,
        "ecdsa-sha2-nistp256" => Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
        "ecdsa-sha2-nistp384" => Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP384,
        },
        "ecdsa-sha2-nistp521" => Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP521,
        },
        "rsa-sha2-512" => Algorithm::Rsa {
            hash: Some(HashAlg::Sha512),
        },
        "rsa-sha2-256" => Algorithm::Rsa {
            hash: Some(HashAlg::Sha256),
        },
        "ssh-rsa" => Algorithm::Rsa { hash: None },
        "ssh-dss" => Algorithm::Dsa,
        _ => return None,
    })
}

/// A HostKeyAlgorithms value that asks the server for one key type first and otherwise keeps the
/// usual order. It is spelled out in full so it means the same to every engine.
pub fn host_key_algorithms_preferring(key_type: &str) -> String {
    let preferred: Vec<&str> = if key_type == "ssh-rsa" {
        vec!["rsa-sha2-512", "rsa-sha2-256", "ssh-rsa"]
    } else {
        vec![key_type]
    };
    preferred
        .iter()
        .copied()
        .chain(
            DEFAULT_SERVER_HOST_KEY
                .iter()
                .copied()
                .filter(|n| !preferred.contains(n)),
        )
        .collect::<Vec<_>>()
        .join(",")
}

/// A HostKeyAlgorithms value that asks first for the key types known_hosts already holds for a
/// host, the way ssh(1) orders its default list: the algorithms of those types in their usual
/// order, then the rest. Without it a server holding several keys answers with its ed25519 key
/// and a host recorded only with ECDSA or RSA looks new. `None` when no default algorithm
/// signs with a recorded type.
pub fn host_key_algorithms_preferring_known(key_types: &[String]) -> Option<String> {
    let (known, rest): (Vec<&str>, Vec<&str>) =
        DEFAULT_SERVER_HOST_KEY
            .iter()
            .copied()
            .partition(|algorithm| {
                let key_type = match *algorithm {
                    "rsa-sha2-512" | "rsa-sha2-256" => "ssh-rsa",
                    other => other,
                };
                key_types.iter().any(|t| t == key_type)
            });
    (!known.is_empty()).then(|| known.into_iter().chain(rest).collect::<Vec<_>>().join(","))
}

/// The raw ssh_config algorithm settings of one host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AlgorithmSettings {
    pub ciphers: Option<String>,
    pub kex_algorithms: Option<String>,
    pub host_key_algorithms: Option<String>,
    pub macs: Option<String>,
    pub compression: Option<bool>,
}

impl From<&crate::config::ResolvedTarget> for AlgorithmSettings {
    fn from(r: &crate::config::ResolvedTarget) -> Self {
        Self {
            ciphers: r.ciphers.clone(),
            kex_algorithms: r.kex_algorithms.clone(),
            host_key_algorithms: r.host_key_algorithms.clone(),
            macs: r.macs.clone(),
            compression: r.compression,
        }
    }
}

/// A list in the config that leaves nothing the engine could offer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnsupportedAlgorithms {
    /// An exact list without one supported name.
    #[error(
        "none of the {keyword} set for this host (\"{value}\") are supported by the SSH engine"
    )]
    NoneSupported {
        keyword: &'static str,
        value: String,
    },
    /// A removal that takes every default away.
    #[error(
        "the {keyword} set for this host (\"{value}\") leave nothing the SSH engine could offer"
    )]
    NothingLeft {
        keyword: &'static str,
        value: String,
    },
}

/// Translates the config lists; fails when a list leaves no algorithm the engine could offer at
/// all.
pub fn connection_algorithms(
    settings: &AlgorithmSettings,
) -> Result<ConnectionAlgorithms, UnsupportedAlgorithms> {
    let mut out = ConnectionAlgorithms::default();
    for category in Category::ALL {
        let value = match category {
            Category::Ciphers => &settings.ciphers,
            Category::KexAlgorithms => &settings.kex_algorithms,
            Category::HostKeyAlgorithms => &settings.host_key_algorithms,
            Category::Macs => &settings.macs,
        };
        let Some(value) = value.as_deref().filter(|v| !v.is_empty()) else {
            continue;
        };
        let list = final_list(value, category, &mut out.notes)?;
        match category {
            Category::Ciphers => out.cipher = list,
            Category::KexAlgorithms => out.kex = list,
            Category::HostKeyAlgorithms => out.host_key = list,
            Category::Macs => out.mac = list,
        }
    }
    if let Some(compression) = settings.compression {
        // `Compression yes` prefers zlib the way `ssh -C` does; `no` stops a zlib-preferring
        // server from winning.
        out.compression = Some(if compression {
            vec!["zlib@openssh.com".into(), "zlib".into(), "none".into()]
        } else {
            vec!["none".into()]
        });
    }
    Ok(out)
}

/// The list one config value leaves of a category; `None` when it changes nothing.
fn final_list(
    value: &str,
    category: Category,
    notes: &mut Vec<String>,
) -> Result<Option<Vec<String>>, UnsupportedAlgorithms> {
    #[derive(PartialEq)]
    enum Mode {
        Exact,
        Append,
        Prepend,
        Remove,
    }
    let (mode, list) = match value.chars().next() {
        Some('+') => (Mode::Append, &value[1..]),
        Some('^') => (Mode::Prepend, &value[1..]),
        Some('-') => (Mode::Remove, &value[1..]),
        _ => (Mode::Exact, value),
    };
    let supported = category.supported();
    let defaults = category.defaults();
    let mut names: Vec<&str> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    for token in list
        .split(',')
        .map(|t| t.trim().to_lowercase())
        .filter(|t| !t.is_empty())
    {
        let matches = expand_entry(&token, &supported);
        // Removing an algorithm the engine never offers is a no-op, not a surprise.
        if matches.is_empty() && mode != Mode::Remove {
            dropped.push(token.clone());
        }
        for name in matches {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    if !dropped.is_empty() {
        notes.push(format!(
            "{}: skipping {} — not supported by the SSH engine.",
            category.keyword(),
            dropped.join(", ")
        ));
    }
    let owned = |list: Vec<&str>| list.into_iter().map(str::to_string).collect::<Vec<_>>();
    if mode == Mode::Exact {
        if names.is_empty() {
            return Err(UnsupportedAlgorithms::NoneSupported {
                keyword: category.keyword(),
                value: value.to_string(),
            });
        }
        return Ok(Some(owned(names)));
    }
    let result: Vec<&str> = match mode {
        Mode::Append => defaults
            .iter()
            .copied()
            .chain(names.iter().copied().filter(|n| !defaults.contains(n)))
            .collect(),
        // `^` moves an algorithm that is already offered to the head, as in OpenSSH.
        Mode::Prepend => names
            .iter()
            .copied()
            .chain(defaults.iter().copied().filter(|d| !names.contains(d)))
            .collect(),
        _ => defaults
            .iter()
            .copied()
            .filter(|d| !names.contains(d))
            .collect(),
    };
    if result == defaults {
        return Ok(None);
    }
    if result.is_empty() {
        return Err(UnsupportedAlgorithms::NothingLeft {
            keyword: category.keyword(),
            value: value.to_string(),
        });
    }
    Ok(Some(owned(result)))
}

/// Expand one list entry against the supported table: exact name or `*`/`?` pattern.
fn expand_entry<'a>(token: &str, supported: &[&'a str]) -> Vec<&'a str> {
    if !token.contains(['*', '?']) {
        return supported.iter().copied().filter(|s| *s == token).collect();
    }
    supported
        .iter()
        .copied()
        .filter(|name| glob_match(token, name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(f: impl FnOnce(&mut AlgorithmSettings)) -> AlgorithmSettings {
        let mut s = AlgorithmSettings::default();
        f(&mut s);
        s
    }

    fn v(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    /// The defaults of a category, then `more`.
    fn defaults_and(category: Category, more: &[&str]) -> Vec<String> {
        v(&[category.defaults(), more].concat())
    }

    /// The defaults of a category without the names `drop` picks.
    fn defaults_without(category: Category, drop: impl Fn(&str) -> bool) -> Vec<String> {
        category
            .defaults()
            .iter()
            .filter(|name| !drop(name))
            .map(|name| name.to_string())
            .collect()
    }

    #[test]
    fn returns_no_override_when_the_config_sets_nothing() {
        let out = connection_algorithms(&AlgorithmSettings::default()).unwrap();
        assert!(out.is_default());
        assert!(out.notes.is_empty());
    }

    #[test]
    fn maps_a_bare_list_to_exactly_that_list_order_preserved() {
        let out = connection_algorithms(&settings(|s| {
            s.ciphers = Some("aes128-cbc,aes256-ctr".into())
        }))
        .unwrap();
        assert_eq!(out.cipher, Some(v(&["aes128-cbc", "aes256-ctr"])));
        assert_eq!(
            out,
            ConnectionAlgorithms {
                cipher: out.cipher.clone(),
                ..ConnectionAlgorithms::default()
            }
        );
    }

    #[test]
    fn applies_prefixes_to_the_defaults() {
        let out = connection_algorithms(&settings(|s| {
            s.kex_algorithms =
                Some("+diffie-hellman-group14-sha1,diffie-hellman-group-exchange-sha1".into());
            s.host_key_algorithms = Some("^ssh-rsa".into());
            s.macs = Some("-hmac-sha1".into());
        }))
        .unwrap();
        assert_eq!(
            out.kex,
            Some(defaults_and(
                Category::KexAlgorithms,
                &[
                    "diffie-hellman-group14-sha1",
                    "diffie-hellman-group-exchange-sha1"
                ]
            ))
        );
        // `^` moves an algorithm that is already offered to the head, as in OpenSSH.
        let mut host_key = v(&["ssh-rsa"]);
        host_key.extend(defaults_without(Category::HostKeyAlgorithms, |n| {
            n == "ssh-rsa"
        }));
        assert_eq!(out.host_key, Some(host_key));
        assert_eq!(
            out.mac,
            Some(defaults_without(Category::Macs, |n| n == "hmac-sha1"))
        );
        assert_eq!(out.cipher, None);
    }

    #[test]
    fn expands_wildcard_patterns_against_the_supported_table() {
        let out = connection_algorithms(&settings(|s| s.ciphers = Some("+*cbc".into()))).unwrap();
        assert_eq!(
            out.cipher,
            Some(defaults_and(
                Category::Ciphers,
                &["aes256-cbc", "aes192-cbc", "aes128-cbc", "3des-cbc"]
            ))
        );
        let out = connection_algorithms(&settings(|s| s.ciphers = Some("-*ctr".into()))).unwrap();
        assert_eq!(
            out.cipher,
            Some(defaults_without(Category::Ciphers, |n| n.ends_with("-ctr")))
        );
    }

    #[test]
    fn drops_entries_the_engine_does_not_implement_and_reports_them() {
        let out = connection_algorithms(&settings(|s| {
            s.kex_algorithms = Some("+curve448-sha512,diffie-hellman-group14-sha1".into())
        }))
        .unwrap();
        assert_eq!(
            out.kex,
            Some(defaults_and(
                Category::KexAlgorithms,
                &["diffie-hellman-group14-sha1"]
            ))
        );
        assert_eq!(out.notes.len(), 1);
        assert!(out.notes[0].contains("KexAlgorithms"));
        assert!(out.notes[0].contains("curve448-sha512"));
    }

    #[test]
    fn omits_the_category_when_nothing_supported_remains_to_append() {
        let out = connection_algorithms(&settings(|s| {
            s.kex_algorithms = Some("+curve448-sha512".into())
        }))
        .unwrap();
        assert!(out.is_default());
        assert_eq!(out.notes.len(), 1);
    }

    #[test]
    fn omits_the_category_when_a_list_changes_nothing_about_the_defaults() {
        let out = connection_algorithms(&settings(|s| {
            s.kex_algorithms = Some("+curve25519-sha256".into())
        }))
        .unwrap();
        assert_eq!(out, ConnectionAlgorithms::default());
        // Nothing ending in cbc is offered unless a host asks for it.
        let out = connection_algorithms(&settings(|s| s.ciphers = Some("-*cbc".into()))).unwrap();
        assert_eq!(out, ConnectionAlgorithms::default());
    }

    #[test]
    fn silently_ignores_removals_of_algorithms_the_engine_never_offers() {
        let out =
            connection_algorithms(&settings(|s| s.macs = Some("-umac-64@openssh.com".into())))
                .unwrap();
        assert!(out.is_default());
        assert!(out.notes.is_empty());
    }

    #[test]
    fn rejects_an_exact_list_with_no_supported_entries() {
        let err = connection_algorithms(&settings(|s| s.ciphers = Some("chacha8-poly1305".into())))
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "none of the Ciphers set for this host (\"chacha8-poly1305\") are supported by the SSH engine"
        );
    }

    #[test]
    fn rejects_a_removal_that_leaves_nothing_to_offer() {
        let err = connection_algorithms(&settings(|s| s.macs = Some("-*".into()))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the MACs set for this host (\"-*\") leave nothing the SSH engine could offer"
        );
    }

    #[test]
    fn maps_compression_yes_no_to_a_compression_preference_and_leaves_unset_alone() {
        let yes = connection_algorithms(&settings(|s| s.compression = Some(true))).unwrap();
        assert_eq!(
            yes.compression,
            Some(v(&["zlib@openssh.com", "zlib", "none"]))
        );
        let no = connection_algorithms(&settings(|s| s.compression = Some(false))).unwrap();
        assert_eq!(no.compression, Some(v(&["none"])));
        assert!(
            connection_algorithms(&AlgorithmSettings::default())
                .unwrap()
                .compression
                .is_none()
        );
    }

    #[test]
    fn handles_the_legacy_console_server_recipe_end_to_end() {
        let out = connection_algorithms(&settings(|s| {
            s.ciphers = Some("aes128-cbc".into());
            s.kex_algorithms =
                Some("+diffie-hellman-group14-sha1,diffie-hellman-group-exchange-sha1".into());
            s.host_key_algorithms = Some("+ssh-dss".into());
        }))
        .unwrap();
        assert_eq!(out.cipher, Some(v(&["aes128-cbc"])));
        assert_eq!(
            out.kex,
            Some(defaults_and(
                Category::KexAlgorithms,
                &[
                    "diffie-hellman-group14-sha1",
                    "diffie-hellman-group-exchange-sha1"
                ]
            ))
        );
        assert_eq!(
            out.host_key,
            Some(defaults_and(Category::HostKeyAlgorithms, &["ssh-dss"]))
        );
        assert!(out.notes.is_empty());
        // The final lists are what the client offers.
        let preferred = out.preferred();
        assert_eq!(
            preferred
                .cipher
                .iter()
                .map(|c| c.as_ref())
                .collect::<Vec<_>>(),
            vec!["aes128-cbc"]
        );
        assert!(
            preferred
                .kex
                .iter()
                .any(|k| k.as_ref() == "diffie-hellman-group14-sha1")
        );
        assert!(preferred.kex.iter().any(|k| k.as_ref() == "ext-info-c"));
    }

    #[test]
    fn keeps_what_old_network_gear_needs_within_reach() {
        let supported = supported_algorithms();
        let get = |k: &str| supported.iter().find(|(kw, _)| *kw == k).unwrap().1.clone();
        for kex in [
            "diffie-hellman-group1-sha1",
            "diffie-hellman-group14-sha1",
            "diffie-hellman-group-exchange-sha1",
            "ecdh-sha2-nistp256",
        ] {
            assert!(get("KexAlgorithms").contains(&kex), "{kex}");
        }
        for cipher in ["aes128-cbc", "3des-cbc", "aes256-ctr"] {
            assert!(get("Ciphers").contains(&cipher), "{cipher}");
        }
        for mac in ["hmac-sha1", "hmac-sha2-256"] {
            assert!(get("MACs").contains(&mac), "{mac}");
        }
        for key in ["ssh-rsa", "ssh-dss", "ssh-ed25519"] {
            assert!(get("HostKeyAlgorithms").contains(&key), "{key}");
        }
    }

    #[test]
    fn offers_ssh_dss_only_to_a_host_that_asks_for_it() {
        assert!(!DEFAULT_SERVER_HOST_KEY.contains(&"ssh-dss"));
        assert!(Category::HostKeyAlgorithms.supported().contains(&"ssh-dss"));
    }

    #[test]
    fn every_supported_name_is_one_the_engine_negotiates() {
        for name in Category::Ciphers.supported() {
            assert!(cipher::Name::try_from(name).is_ok(), "cipher {name}");
        }
        for name in Category::KexAlgorithms.supported() {
            assert!(kex::Name::try_from(name).is_ok(), "kex {name}");
        }
        for name in Category::Macs.supported() {
            assert!(mac::Name::try_from(name).is_ok(), "mac {name}");
        }
        for name in DEFAULT_COMPRESSION {
            assert!(
                compression::Name::try_from(*name).is_ok(),
                "compression {name}"
            );
        }
        for name in Category::HostKeyAlgorithms.supported() {
            assert!(host_key_algorithm(name).is_some(), "host key {name}");
        }
    }

    #[test]
    fn the_post_quantum_exchanges_lead_the_defaults_and_the_nist_hybrids_wait_for_a_request() {
        assert_eq!(
            DEFAULT_KEX[..3],
            [
                "mlkem768x25519-sha256",
                "sntrup761x25519-sha512",
                "sntrup761x25519-sha512@openssh.com"
            ]
        );
        let supported = Category::KexAlgorithms.supported();
        for name in EXTRA_KEX {
            assert!(supported.contains(name), "{name}");
            assert!(!DEFAULT_KEX.contains(name), "{name}");
        }
        // What is gone with the old engine stays gone.
        for (category, name) in [
            (Category::Ciphers, "arcfour"),
            (Category::Ciphers, "blowfish-cbc"),
            (Category::Ciphers, "cast128-cbc"),
            (Category::Macs, "hmac-md5"),
            (Category::Macs, "hmac-sha1-96"),
            (Category::Macs, "hmac-md5-96"),
            (Category::Macs, "hmac-ripemd160"),
        ] {
            assert!(!category.supported().contains(&name), "{name}");
        }
    }

    #[test]
    fn a_requested_list_replaces_the_default_and_keeps_its_order() {
        let preferred = ConnectionAlgorithms {
            cipher: Some(v(&["3des-cbc", "aes128-ctr", "nope"])),
            ..ConnectionAlgorithms::default()
        }
        .preferred();
        let ciphers: Vec<&str> = preferred.cipher.iter().map(|c| c.as_ref()).collect();
        assert_eq!(ciphers, ["3des-cbc", "aes128-ctr"]);
        assert_eq!(preferred.mac.len(), DEFAULT_MAC.len());
    }

    #[test]
    fn asks_a_pinned_host_for_its_key_type_first_and_keeps_the_usual_order_after_it() {
        let mut expected = vec!["ecdsa-sha2-nistp256".to_string()];
        expected.extend(defaults_without(Category::HostKeyAlgorithms, |n| {
            n == "ecdsa-sha2-nistp256"
        }));
        assert_eq!(
            host_key_algorithms_preferring("ecdsa-sha2-nistp256")
                .split(',')
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            host_key_algorithms_preferring("ssh-rsa"),
            "rsa-sha2-512,rsa-sha2-256,ssh-rsa,ssh-ed25519,ecdsa-sha2-nistp256,ecdsa-sha2-nistp384,ecdsa-sha2-nistp521"
        );
    }

    #[test]
    fn asks_first_for_the_key_types_known_hosts_holds() {
        assert_eq!(
            host_key_algorithms_preferring_known(&v(&["ssh-rsa", "ecdsa-sha2-nistp256"]))
                .as_deref(),
            Some(
                "ecdsa-sha2-nistp256,rsa-sha2-512,rsa-sha2-256,ssh-rsa,ssh-ed25519,ecdsa-sha2-nistp384,ecdsa-sha2-nistp521"
            )
        );
        assert_eq!(host_key_algorithms_preferring_known(&[]), None);
        // A type the default list never offers changes nothing.
        assert_eq!(host_key_algorithms_preferring_known(&v(&["ssh-dss"])), None);
    }
}
