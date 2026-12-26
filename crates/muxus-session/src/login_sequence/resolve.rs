//! Which login sequence a session runs (`server/src/login-sequence/resolve.ts`).

use muxus_core::api::LoginSequence;
use muxus_core::folder_paths::folder_chain;

/// A host whose Muxus metadata can carry a login sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginSequenceHost {
    /// An ssh_config alias.
    Alias(String),
    /// A saved host.
    Profile(String),
}

/// A host's own login sequence entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostLoginSequence {
    /// The host's own sequence; `None` inherits.
    pub login_sequence: Option<LoginSequence>,
    /// The host's folder.
    pub group: Option<String>,
}

/// What the resolver needs to know; satisfied by the store.
pub trait LoginSequenceSource {
    /// The host's entry; `None` for an unknown host.
    fn host_login_sequence(&self, host: &LoginSequenceHost) -> Option<HostLoginSequence>;
    /// The login sequence a folder sets, if any.
    fn folder_login_sequence(&self, path: &str) -> Option<LoginSequence>;
    /// The shared sessions link a Muxus-owned host came from, if any.
    fn shared_source_for_saved_host(&self, _id: &str) -> Option<String> {
        None
    }
}

/// The sequence a session to this host runs: the host's own, or else the
/// nearest folder's that sets one. An empty sequence on the host or on a
/// folder means "none" and ends the search, so a folder's sequence can be
/// switched off for one host or one subfolder.
pub fn resolve_login_sequence(
    source: &dyn LoginSequenceSource,
    host: &LoginSequenceHost,
) -> Option<LoginSequence> {
    let entry = source.host_login_sequence(host)?;
    // A folder's sequence may type vault secrets; a shared list changes without the user
    // looking, so its hosts do not inherit one.
    let listed = matches!(
        host,
        LoginSequenceHost::Profile(id) if source.shared_source_for_saved_host(id).is_some()
    );
    let sequence = match entry.login_sequence {
        Some(sequence) => sequence,
        None if listed => return None,
        None => folder_chain(entry.group.as_deref().unwrap_or(""))
            .iter()
            .find_map(|path| source.folder_login_sequence(path))?,
    };
    (!sequence.steps.is_empty()).then_some(sequence)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A saved host in the folder Lab, which sets a sequence.
    struct Source {
        own: Option<LoginSequence>,
        listed: bool,
    }

    fn sequence(text: &str) -> LoginSequence {
        LoginSequence {
            steps: vec![muxus_core::api::LoginSequenceStep::Send(
                muxus_core::api::LoginSendStep {
                    id: "1".into(),
                    text: text.into(),
                    enter: true,
                },
            )],
        }
    }

    impl LoginSequenceSource for Source {
        fn host_login_sequence(&self, _: &LoginSequenceHost) -> Option<HostLoginSequence> {
            Some(HostLoginSequence {
                login_sequence: self.own.clone(),
                group: Some("Lab".into()),
            })
        }

        fn folder_login_sequence(&self, path: &str) -> Option<LoginSequence> {
            (path == "Lab").then(|| sequence("folder"))
        }

        fn shared_source_for_saved_host(&self, _: &str) -> Option<String> {
            self.listed.then(|| "source-1".to_string())
        }
    }

    // `shared-session-routes.test.ts`: "keeps the folder's passwords, agent forwarding and
    // login sequence from its hosts" (the login sequence).
    #[test]
    fn a_host_of_a_shared_list_runs_its_own_sequence_but_never_its_folders() {
        let host = LoginSequenceHost::Profile("router".into());
        let resolve = |own: Option<LoginSequence>, listed| {
            resolve_login_sequence(&Source { own, listed }, &host)
        };
        assert_eq!(resolve(None, false), Some(sequence("folder")));
        assert_eq!(resolve(None, true), None);
        assert_eq!(resolve(Some(sequence("own")), true), Some(sequence("own")));
        // An ssh_config alias is the user's own host, whatever its name.
        let alias = LoginSequenceHost::Alias("router".into());
        let source = Source {
            own: None,
            listed: true,
        };
        assert_eq!(
            resolve_login_sequence(&source, &alias),
            Some(sequence("folder"))
        );
    }
}
