//! The order agent identities are offered in (`server/src/ssh/identity.ts`).

use russh::keys::Algorithm;
use russh::keys::agent::AgentIdentity;

/// Where OpenSSH puts an agent identity in its offers; lower goes first. Certificates come
/// before plain keys; among security key certificates, one that needs no touch comes first and
/// one that needs a PIN comes last.
pub fn agent_identity_rank(identity: &AgentIdentity) -> u8 {
    let AgentIdentity::Certificate { certificate, .. } = identity else {
        return 3;
    };
    let security_key = matches!(
        certificate.algorithm(),
        Algorithm::SkEd25519 | Algorithm::SkEcdsaSha2NistP256
    );
    if !security_key {
        return 1;
    }
    if certificate
        .critical_options()
        .contains_key("verify-required")
    {
        return 2;
    }
    if certificate.extensions().contains_key("no-touch-required") {
        return 0;
    }
    1
}

/// The identities of an agent in the order OpenSSH offers them: by [`agent_identity_rank`], each
/// rank in the agent's own order. A server with a low MaxAuthTries then still sees the
/// certificate it trusts.
pub fn order_agent_identities(mut identities: Vec<AgentIdentity>) -> Vec<AgentIdentity> {
    // A stable sort keeps the agent's order within a rank.
    identities.sort_by_key(agent_identity_rank);
    identities
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/server/agent-identity-order.test.ts.

    use russh::keys::PrivateKey;
    use russh::keys::ssh_key::certificate::{Builder, CertType};

    use super::*;
    use crate::responsive_agent::identity_comment;
    use crate::testing::agent::{SoftSecurityKey, ed25519};

    /// A certificate for `key`, signed by a throwaway CA.
    fn certificate(
        key: &russh::keys::PublicKey,
        critical: &[&str],
        extensions: &[&str],
        comment: &str,
    ) -> AgentIdentity {
        let mut builder = Builder::new_with_random_nonce(
            &mut russh::keys::key::safe_rng(),
            key.key_data().clone(),
            0,
            u64::MAX - 1,
        )
        .unwrap();
        builder.cert_type(CertType::User).unwrap();
        builder.key_id("key-id").unwrap();
        builder.valid_principal("alice").unwrap();
        for name in critical {
            builder.critical_option(*name, "").unwrap();
        }
        for name in extensions {
            builder.extension(*name, "").unwrap();
        }
        AgentIdentity::Certificate {
            certificate: builder.sign(&ed25519()).unwrap(),
            comment: comment.into(),
        }
    }

    fn plain(key: &PrivateKey, comment: &str) -> AgentIdentity {
        AgentIdentity::PublicKey {
            key: key.public_key().clone(),
            comment: comment.into(),
        }
    }

    fn ecdsa() -> PrivateKey {
        PrivateKey::random(
            &mut russh::keys::key::safe_rng(),
            Algorithm::Ecdsa {
                curve: russh::keys::EcdsaCurve::NistP256,
            },
        )
        .unwrap()
    }

    fn comments(identities: &[AgentIdentity]) -> Vec<&str> {
        identities.iter().map(identity_comment).collect()
    }

    #[test]
    fn puts_a_certificate_ahead_of_the_plain_keys_listed_before_it() {
        let ordered = order_agent_identities(vec![
            plain(&ed25519(), "ed25519"),
            plain(&ecdsa(), "ecdsa"),
            certificate(ecdsa().public_key(), &[], &[], "cert"),
        ]);
        assert_eq!(comments(&ordered), ["cert", "ed25519", "ecdsa"]);
    }

    #[test]
    fn keeps_the_agent_order_within_certificates_and_within_plain_keys() {
        let ordered = order_agent_identities(vec![
            plain(&ed25519(), "a"),
            certificate(ed25519().public_key(), &[], &[], "cert a"),
            plain(&ecdsa(), "b"),
            certificate(ecdsa().public_key(), &[], &[], "cert b"),
        ]);
        assert_eq!(comments(&ordered), ["cert a", "cert b", "a", "b"]);
    }

    #[test]
    fn ranks_security_key_certificates_by_touch_and_pin_like_openssh() {
        let sk_ed25519 = SoftSecurityKey::ed25519().public;
        let sk_ecdsa = SoftSecurityKey::ecdsa().public;
        assert_eq!(
            agent_identity_rank(&certificate(
                &sk_ed25519,
                &[],
                &["permit-pty", "no-touch-required"],
                ""
            )),
            0
        );
        assert_eq!(
            agent_identity_rank(&certificate(&sk_ecdsa, &[], &[], "")),
            1
        );
        assert_eq!(
            agent_identity_rank(&certificate(&sk_ecdsa, &["verify-required"], &[], "")),
            2
        );
        // A PIN outweighs the missing touch.
        assert_eq!(
            agent_identity_rank(&certificate(
                &sk_ed25519,
                &["verify-required"],
                &["no-touch-required"],
                ""
            )),
            2
        );
        // The options only count for security keys.
        assert_eq!(
            agent_identity_rank(&certificate(
                ed25519().public_key(),
                &[],
                &["no-touch-required"],
                ""
            )),
            1
        );
        assert_eq!(
            agent_identity_rank(&AgentIdentity::PublicKey {
                key: sk_ed25519,
                comment: "plain security key".into(),
            }),
            3
        );
    }
}
