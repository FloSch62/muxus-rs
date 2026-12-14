//! Hosts the monitor keeps a connection to (`client/src/host-monitor-keep.ts`), so they have a
//! row without a session being open. Muxus connects to nothing for the monitor unless the host
//! is on this list, and only while a monitor is open in the window.
//!
//! Connecting never asks: a host that wants a password, a code or a host key answer waits as
//! "sign-in needed" until the user connects it by hand.
//!
//! [`KeptHosts`] makes the decisions and holds no connection: it tells its owner which dials to
//! start, which to let go and when to try again, and hears back how each dial went. Every dial
//! carries a [`DialAttempt::id`]; news about an attempt that a newer one replaced, or about a
//! host that left the list, is ignored, as the TypeScript does with its abort controllers.

use std::collections::HashMap;
use std::time::Duration;

use crate::features::environments::model::EnvironmentHost;
use crate::model::SshProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeptHostStatus {
    Connecting,
    Connected,
    /// The login needs the user: a password, a second factor, an unknown host key.
    SignIn,
    /// The dial failed or the connection dropped; it is tried again by itself.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptHostState {
    pub status: KeptHostStatus,
    /// The connection the monitor holds, once it is up.
    pub conn_id: Option<String>,
    pub message: Option<String>,
}

impl KeptHostState {
    pub fn new(status: KeptHostStatus) -> Self {
        Self {
            status,
            conn_id: None,
            message: None,
        }
    }

    fn with_message(status: KeptHostStatus, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(status)
        }
    }
}

/// Waits before each redial; the last one repeats.
pub const KEPT_HOST_RETRY_DELAYS_MS: [u64; 5] = [15_000, 30_000, 60_000, 120_000, 300_000];

/// The wait before redialing after `attempts` failed dials in a row.
pub fn kept_host_retry_delay(attempts: u32) -> Duration {
    let index = (attempts as usize).min(KEPT_HOST_RETRY_DELAYS_MS.len());
    let millis = index
        .checked_sub(1)
        .map_or(0, |index| KEPT_HOST_RETRY_DELAYS_MS[index]);
    Duration::from_millis(millis)
}

/// The key of an ad-hoc target on the keep-connected list, which no sidebar host stands for:
/// `target:<[user@]host[:port]>`, as the containers' hosts name it.
pub const TARGET_KEY: &str = "target:";

/// The keep-connected list as hosts: each key's sidebar host, or the ad-hoc target it names.
/// Keys of hosts that no longer exist are left out.
pub fn resolve_kept_hosts(
    keys: &[String],
    sidebar_host: impl Fn(&str) -> Option<EnvironmentHost>,
) -> Vec<EnvironmentHost> {
    keys.iter()
        .filter_map(|key| {
            sidebar_host(key).or_else(|| {
                let target = key.strip_prefix(TARGET_KEY)?;
                Some(EnvironmentHost {
                    key: key.clone(),
                    label: target.to_owned(),
                    profile: Some(SshProfile::new(target.to_owned())),
                    ..EnvironmentHost::default()
                })
            })
        })
        .collect()
}

/// Whether the monitor can hold a connection to `host`: it needs a profile to dial, and a host
/// that runs the computer's `ssh` program cannot be dialed by any feature.
pub fn can_keep(host: &EnvironmentHost) -> bool {
    host.profile.is_some() && !host.uses_system_open_ssh()
}

/// One dial to start. Dial `profile`; when `interactive`, answer its prompts through the user,
/// otherwise refuse every prompt and report that the user is needed. A newer attempt for the
/// same key replaces this one: close its connection.
#[derive(Debug, Clone, PartialEq)]
pub struct DialAttempt {
    pub key: String,
    pub id: u64,
    pub profile: SshProfile,
    pub interactive: bool,
}

/// What [`KeptHosts::sync`] asks of its owner.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeepChanges {
    /// Hosts that left the list: drop their dial, connection and retry timer.
    pub release: Vec<String>,
    pub dial: Vec<DialAttempt>,
}

/// A redial to schedule: after `delay`, call [`KeptHosts::retry`] with `attempt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    pub attempt: u64,
    pub delay: Duration,
}

#[derive(Debug)]
struct Kept {
    host: EnvironmentHost,
    /// The attempt whose news counts.
    attempt: u64,
    /// The attempt a pending redial timer was set for.
    retry: Option<u64>,
    /// Failed dials in a row.
    attempts: u32,
    state: KeptHostState,
}

/// The monitor's own connections, by host key.
#[derive(Debug, Default)]
pub struct KeptHosts {
    kept: HashMap<String, Kept>,
    next_attempt: u64,
}

impl KeptHosts {
    pub fn new() -> Self {
        Self::default()
    }

    /// How each kept host's connection stands, by host key.
    pub fn states(&self) -> HashMap<String, KeptHostState> {
        self.kept
            .iter()
            .map(|(key, entry)| (key.clone(), entry.state.clone()))
            .collect()
    }

    pub fn state(&self, key: &str) -> Option<&KeptHostState> {
        self.kept.get(key).map(|entry| &entry.state)
    }

    /// Hold a connection to exactly these hosts: dial the new ones, let go of the ones that left
    /// the list. A host already connected through a session shares that connection, so nothing
    /// is dialed twice.
    pub fn sync(&mut self, hosts: &[EnvironmentHost]) -> KeepChanges {
        let mut wanted: Vec<&EnvironmentHost> = Vec::new();
        for host in hosts.iter().filter(|host| can_keep(host)) {
            match wanted.iter_mut().find(|known| known.key == host.key) {
                Some(known) => *known = host,
                None => wanted.push(host),
            }
        }
        let mut changes = KeepChanges::default();
        self.kept.retain(|key, _| {
            let keep = wanted.iter().any(|host| &host.key == key);
            if !keep {
                changes.release.push(key.clone());
            }
            keep
        });
        changes.release.sort();
        for host in wanted {
            if let Some(known) = self.kept.get_mut(&host.key) {
                // Its label or colour may have changed; the connection is the same.
                known.host = host.clone();
                continue;
            }
            self.kept.insert(
                host.key.clone(),
                Kept {
                    host: host.clone(),
                    attempt: 0,
                    retry: None,
                    attempts: 0,
                    state: KeptHostState::new(KeptHostStatus::Connecting),
                },
            );
            changes.dial.extend(self.connect(&host.key, false));
        }
        changes
    }

    /// Let go of every connection the monitor holds: it closed. Returns the released keys.
    pub fn release_all(&mut self) -> Vec<String> {
        let mut keys: Vec<String> = self.kept.drain().map(|(key, _)| key).collect();
        keys.sort();
        keys
    }

    /// Connect a host by hand, answering its prompts through the user.
    pub fn connect_by_hand(&mut self, key: &str) -> Option<DialAttempt> {
        self.connect(key, true)
    }

    /// A redial timer fired. Dials again unless the host left or a newer dial replaced the one
    /// the timer was set for.
    pub fn retry(&mut self, attempt: u64) -> Option<DialAttempt> {
        let key = self
            .kept
            .iter()
            .find(|(_, entry)| entry.retry == Some(attempt))
            .map(|(key, _)| key.clone())?;
        self.connect(&key, false)
    }

    /// Dial one host, replacing its current dial and any pending redial.
    fn connect(&mut self, key: &str, interactive: bool) -> Option<DialAttempt> {
        let entry = self.kept.get_mut(key)?;
        let profile = entry.host.profile.clone()?;
        self.next_attempt += 1;
        entry.attempt = self.next_attempt;
        entry.retry = None;
        entry.state = KeptHostState::new(KeptHostStatus::Connecting);
        Some(DialAttempt {
            key: key.to_owned(),
            id: entry.attempt,
            profile,
            interactive,
        })
    }

    fn current(&mut self, attempt: &DialAttempt) -> Option<&mut Kept> {
        self.kept
            .get_mut(&attempt.key)
            .filter(|entry| entry.attempt == attempt.id)
    }

    /// The dial is up. `false`: the attempt no longer counts, so close the connection.
    pub fn connected(&mut self, attempt: &DialAttempt, conn_id: &str) -> bool {
        let Some(entry) = self.current(attempt) else {
            return false;
        };
        entry.attempts = 0;
        entry.state = KeptHostState {
            conn_id: Some(conn_id.to_owned()),
            ..KeptHostState::new(KeptHostStatus::Connected)
        };
        true
    }

    /// The dial failed. `needs_user`: a prompt was refused because nobody may be asked.
    pub fn dial_failed(
        &mut self,
        attempt: &DialAttempt,
        message: &str,
        needs_user: bool,
    ) -> Option<Retry> {
        let entry = self.current(attempt)?;
        if needs_user {
            entry.state = KeptHostState::with_message(KeptHostStatus::SignIn, "Sign-in needed");
            return None;
        }
        entry.attempts += 1;
        entry.state = KeptHostState::with_message(KeptHostStatus::Failed, message);
        // A cancelled prompt is the user's answer, not a failure to try again.
        (!attempt.interactive).then(|| Self::schedule_retry(entry))
    }

    /// The connection of a dial that was up dropped; `reason` in the backend's words.
    pub fn closed(&mut self, attempt: &DialAttempt, reason: Option<&str>) -> Option<Retry> {
        let entry = self.current(attempt)?;
        entry.attempts += 1;
        entry.state = KeptHostState::with_message(
            KeptHostStatus::Failed,
            reason.unwrap_or("The connection was lost."),
        );
        Some(Self::schedule_retry(entry))
    }

    fn schedule_retry(entry: &mut Kept) -> Retry {
        entry.retry = Some(entry.attempt);
        Retry {
            attempt: entry.attempt,
            delay: kept_host_retry_delay(entry.attempts),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_an_ad_hoc_target_by_its_key_and_drops_hosts_that_left() {
        let keys = vec![
            "ssh:web-01".to_owned(),
            "target:root@192.0.2.9:2222".to_owned(),
            "profile:gone".to_owned(),
        ];
        let resolved = resolve_kept_hosts(&keys, |key| {
            (key == "ssh:web-01").then(|| EnvironmentHost {
                label: "Web 01".into(),
                profile: Some(SshProfile::new("web-01")),
                ..host(key)
            })
        });
        let shown: Vec<_> = resolved
            .iter()
            .map(|host| {
                (
                    host.key.as_str(),
                    host.label.as_str(),
                    host.profile.as_ref().map(|profile| profile.target.as_str()),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("ssh:web-01", "Web 01", Some("web-01")),
                (
                    "target:root@192.0.2.9:2222",
                    "root@192.0.2.9:2222",
                    Some("root@192.0.2.9:2222")
                ),
            ]
        );
        assert!(can_keep(&resolved[1]));
    }

    fn host(key: &str) -> EnvironmentHost {
        EnvironmentHost {
            key: key.into(),
            label: key.into(),
            profile: Some(SshProfile::new(key)),
            ..EnvironmentHost::default()
        }
    }

    #[test]
    fn waits_longer_after_each_failure_up_to_five_minutes() {
        let delays: Vec<u64> = (0..7)
            .map(|attempts| kept_host_retry_delay(attempts).as_millis() as u64)
            .collect();
        assert_eq!(
            delays,
            [0, 15_000, 30_000, 60_000, 120_000, 300_000, 300_000]
        );
    }

    #[test]
    fn dials_new_hosts_once_and_lets_go_of_the_ones_that_left() {
        let mut kept = KeptHosts::new();
        let system = EnvironmentHost {
            system_open_ssh: Some(true),
            ..host("openssh:db")
        };
        let changes = kept.sync(&[host("a"), host("b"), EnvironmentHost::local(), system]);
        let mut dialed: Vec<&str> = changes.dial.iter().map(|dial| dial.key.as_str()).collect();
        dialed.sort();
        assert_eq!(dialed, ["a", "b"]);
        assert!(changes.dial.iter().all(|dial| !dial.interactive));
        assert_eq!(kept.state("a").unwrap().status, KeptHostStatus::Connecting);

        let renamed = EnvironmentHost {
            label: "A".into(),
            ..host("a")
        };
        let changes = kept.sync(&[renamed]);
        assert_eq!(changes.release, ["b"]);
        assert!(changes.dial.is_empty());
        assert_eq!(kept.release_all(), ["a"]);
        assert!(kept.states().is_empty());
    }

    #[test]
    fn waits_for_the_user_when_a_login_needs_an_answer() {
        let mut kept = KeptHosts::new();
        let dial = kept.sync(&[host("a")]).dial.remove(0);
        assert_eq!(kept.dial_failed(&dial, "Permission denied", true), None);
        assert_eq!(
            kept.state("a"),
            Some(&KeptHostState::with_message(
                KeptHostStatus::SignIn,
                "Sign-in needed"
            ))
        );

        let by_hand = kept.connect_by_hand("a").unwrap();
        assert!(by_hand.interactive);
        assert_eq!(kept.dial_failed(&by_hand, "Cancelled", false), None);
        assert_eq!(kept.state("a").unwrap().status, KeptHostStatus::Failed);
    }

    #[test]
    fn tries_a_failed_host_again_and_ignores_news_from_replaced_dials() {
        let mut kept = KeptHosts::new();
        let first = kept.sync(&[host("a")]).dial.remove(0);
        let retry = kept.dial_failed(&first, "timed out", false).unwrap();
        assert_eq!(retry.delay, Duration::from_millis(15_000));

        let second = kept.retry(retry.attempt).unwrap();
        assert_eq!(kept.retry(retry.attempt), None);
        assert!(!kept.connected(&first, "c0"));
        assert!(kept.connected(&second, "c1"));
        assert_eq!(kept.state("a").unwrap().conn_id.as_deref(), Some("c1"));

        let retry = kept.closed(&second, None).unwrap();
        assert_eq!(retry.delay, Duration::from_millis(15_000));
        assert_eq!(
            kept.state("a").unwrap().message.as_deref(),
            Some("The connection was lost.")
        );
        kept.connect_by_hand("a");
        assert_eq!(kept.retry(retry.attempt), None);
    }
}
