//! Which hosts git runs on (`client/src/components/source-control-hosts.tsx`): the sidebar
//! host a session is connected to with its own choice, and the list Settings shows of every
//! host source control leaves alone.

use muxus_core::api::OpenSshMetadataPatch;
use muxus_core::js::Patch;
use muxus_store::prefs::state::SourceControlHostChoice;

use super::model::{SourceControlHost, SourceControlHostRecord};
use crate::hosts::managed::{
    ManagedHost, editable_managed_host_for_profile, managed_host_display_name, managed_host_key,
};
use crate::model::{
    ProfileKind, SavedHostProfile, SavedHostProfileExt, SessionProfile, SshHostEntry,
};

fn record_of(host: &ManagedHost) -> SourceControlHostRecord {
    match host {
        ManagedHost::Ssh(entry) => SourceControlHostRecord::Ssh {
            alias: entry.alias.clone(),
        },
        ManagedHost::Profile(entry) => SourceControlHostRecord::Profile {
            id: entry.id.clone(),
        },
    }
}

fn choice_of(host: &ManagedHost) -> Option<bool> {
    host.metadata().and_then(|metadata| metadata.source_control)
}

/// The SSH host a session is connected to, with its own source control choice when the
/// sidebar keeps it. An address typed has no record and no choice.
pub fn source_control_host_for(
    profile: &SessionProfile,
    ssh_hosts: &[SshHostEntry],
    saved_profiles: &[SavedHostProfile],
) -> Option<SourceControlHost> {
    if profile.kind() != ProfileKind::Ssh {
        return None;
    }
    let managed = editable_managed_host_for_profile(profile, ssh_hosts, saved_profiles)?;
    Some(SourceControlHost {
        key: managed_host_key(&managed),
        label: managed_host_display_name(&managed).to_owned(),
        choice: choice_of(&managed),
        record: Some(record_of(&managed)),
    })
}

/// The metadata patch that sets a sidebar host's own choice; `None` follows Settings again.
pub fn source_control_patch(value: Option<bool>) -> OpenSshMetadataPatch {
    OpenSshMetadataPatch {
        source_control: match value {
            Some(value) => Patch::Set(value),
            None => Patch::Clear,
        },
        ..OpenSshMetadataPatch::default()
    }
}

/// How a host of the list is turned on again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnOn {
    /// A sidebar host: its own choice goes back to following Settings.
    Host(SourceControlHostRecord),
    /// An address typed: it leaves the `sourceControlOffHosts` preference.
    Listed,
}

/// A host git is never run on, as Settings lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffHost {
    pub key: String,
    pub label: String,
    pub turn_on: TurnOn,
}

/// Every host git is never run on (`SourceControlOffHosts`): sidebar hosts set to off, in
/// their editor or from the view, and addresses typed that were turned off in the view.
/// Empty reads "None" in Settings.
pub fn off_hosts(
    ssh_hosts: &[SshHostEntry],
    saved_profiles: &[SavedHostProfile],
    off_list: &[SourceControlHostChoice],
) -> Vec<OffHost> {
    let managed = ssh_hosts
        .iter()
        .map(|entry| ManagedHost::ssh(entry.clone()))
        .chain(
            saved_profiles
                .iter()
                .filter(|entry| entry.profile_kind() == ProfileKind::Ssh)
                .map(|entry| ManagedHost::profile(entry.clone())),
        );
    managed
        .filter(|host| choice_of(host) == Some(false))
        .map(|host| OffHost {
            key: managed_host_key(&host),
            label: managed_host_display_name(&host).to_owned(),
            turn_on: TurnOn::Host(record_of(&host)),
        })
        .chain(off_list.iter().map(|host| OffHost {
            key: host.key.clone(),
            label: host.label.clone(),
            turn_on: TurnOn::Listed,
        }))
        .collect()
}

/// The `sourceControlOffHosts` preference without one host.
pub fn without_host(
    off_list: &[SourceControlHostChoice],
    key: &str,
) -> Vec<SourceControlHostChoice> {
    off_list
        .iter()
        .filter(|other| other.key != key)
        .cloned()
        .collect()
}

/// The preference with one host added at its end, once.
pub fn with_host(
    off_list: &[SourceControlHostChoice],
    host: &SourceControlHost,
) -> Vec<SourceControlHostChoice> {
    let mut list = without_host(off_list, &host.key);
    list.push(SourceControlHostChoice {
        key: host.key.clone(),
        label: host.label.clone(),
    });
    list
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{HostMetadata, local_profile, ssh_profile};

    fn saved(id: &str, name: &str, choice: Option<bool>) -> SavedHostProfile {
        let mut metadata = json!({ "profileId": id, "connectCount": 0 });
        if let Some(choice) = choice {
            metadata["sourceControl"] = json!(choice);
        }
        serde_json::from_value(json!({
            "id": id,
            "kind": "ssh",
            "name": name,
            "profile": { "kind": "ssh", "target": format!("{id}.example.test"), "useConfig": false, "profileId": id },
            "metadata": metadata,
            "createdAt": "",
            "updatedAt": "",
        }))
        .expect("a saved host")
    }

    fn config(alias: &str, choice: Option<bool>) -> SshHostEntry {
        let mut entry = crate::hosts::test_support::ssh_host(alias, None);
        if choice.is_some() {
            entry.metadata = Some(HostMetadata {
                profile_id: format!("ssh-{alias}"),
                source_control: choice,
                ..Default::default()
            });
        }
        entry
    }

    fn saved_session(id: &str) -> SessionProfile {
        serde_json::from_value(json!({
            "kind": "ssh", "target": "x", "useConfig": false, "profileId": id,
        }))
        .expect("a session profile")
    }

    #[test]
    fn names_the_sidebar_host_a_session_is_on_with_its_own_choice() {
        let hosts = [config("web-01", Some(false)), config("db-01", None)];
        let profiles = [saved("p-edge", "Edge", Some(true))];
        assert_eq!(
            source_control_host_for(&ssh_profile("web-01"), &hosts, &profiles),
            Some(SourceControlHost {
                key: "ssh:web-01".into(),
                label: "web-01".into(),
                choice: Some(false),
                record: Some(SourceControlHostRecord::Ssh {
                    alias: "web-01".into()
                }),
            })
        );
        // A host that was never given a choice follows Settings.
        assert_eq!(
            source_control_host_for(&ssh_profile("db-01"), &hosts, &profiles)
                .and_then(|host| host.choice),
            None
        );
        assert_eq!(
            source_control_host_for(&saved_session("p-edge"), &hosts, &profiles),
            Some(SourceControlHost {
                key: "profile:p-edge".into(),
                label: "Edge".into(),
                choice: Some(true),
                record: Some(SourceControlHostRecord::Profile {
                    id: "p-edge".into()
                }),
            })
        );
        // An address typed is no host of the sidebar; this computer is no SSH host.
        assert_eq!(
            source_control_host_for(&ssh_profile("203.0.113.7"), &hosts, &profiles),
            None
        );
        assert_eq!(
            source_control_host_for(&local_profile(), &hosts, &profiles),
            None
        );
    }

    #[test]
    fn lists_every_host_git_is_never_run_on() {
        let hosts = [config("web-01", Some(false)), config("db-01", Some(true))];
        let profiles = [
            saved("p-edge", "Edge", Some(false)),
            saved("p-lab", "Lab", None),
        ];
        let typed = [SourceControlHostChoice {
            key: "target:203.0.113.7".into(),
            label: "203.0.113.7".into(),
        }];
        assert_eq!(
            off_hosts(&hosts, &profiles, &typed),
            vec![
                OffHost {
                    key: "ssh:web-01".into(),
                    label: "web-01".into(),
                    turn_on: TurnOn::Host(SourceControlHostRecord::Ssh {
                        alias: "web-01".into()
                    }),
                },
                OffHost {
                    key: "profile:p-edge".into(),
                    label: "Edge".into(),
                    turn_on: TurnOn::Host(SourceControlHostRecord::Profile {
                        id: "p-edge".into()
                    }),
                },
                OffHost {
                    key: "target:203.0.113.7".into(),
                    label: "203.0.113.7".into(),
                    turn_on: TurnOn::Listed,
                },
            ]
        );
        assert!(off_hosts(&[config("db-01", None)], &[], &[]).is_empty());
    }

    #[test]
    fn adds_a_typed_address_to_the_list_once_and_takes_it_out_again() {
        let host = |key: &str, label: &str| SourceControlHost {
            key: key.into(),
            label: label.into(),
            choice: None,
            record: None,
        };
        let choice = |key: &str, label: &str| SourceControlHostChoice {
            key: key.into(),
            label: label.into(),
        };
        let list = with_host(&[], &host("target:a", "a"));
        let list = with_host(&list, &host("target:b", "b"));
        // Turned off again under another name: once in the list, at its end.
        let list = with_host(&list, &host("target:a", "a.example.test"));
        assert_eq!(
            list,
            vec![
                choice("target:b", "b"),
                choice("target:a", "a.example.test")
            ]
        );
        assert_eq!(
            without_host(&list, "target:b"),
            vec![choice("target:a", "a.example.test")]
        );
        assert_eq!(without_host(&list, "target:c"), list);
    }

    #[test]
    fn patches_only_the_choice_of_a_sidebar_host() {
        assert_eq!(
            source_control_patch(Some(false)).source_control,
            Patch::Set(false)
        );
        assert_eq!(source_control_patch(None).source_control, Patch::Clear);
        assert_eq!(
            OpenSshMetadataPatch {
                source_control: Patch::default(),
                ..source_control_patch(Some(true))
            },
            OpenSshMetadataPatch::default()
        );
    }
}
