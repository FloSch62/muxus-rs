//! Saving a host that was only typed (`components/sidebar/useSaveRexHost.ts`): the editor
//! opens filled in with it, and the host that then appears among the saved ones takes over
//! what was read of the typed one, so its sessions move to the new host and into its folder.
//!
//! The rule is here; opening the editor and handing the record over is the window's.

use std::collections::HashSet;

/// How long after the editor closed a new host may still turn up in the list
/// (`SAVED_HOST_WAIT_MS`).
pub const SAVED_HOST_WAIT_MS: i64 = 10_000;

/// A typed host on its way to being a saved one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavingHost {
    /// The key what was read of the typed host is kept under.
    pub from: String,
    /// The hosts there were when the editor opened.
    known: HashSet<String>,
    /// When the editor was first seen closed with no new host yet.
    closed_at: Option<i64>,
}

/// What the list of hosts says of a host being saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavingStep {
    /// Nothing yet: the editor is open, or the list may still be read.
    Waiting,
    /// The host of this key is the one that was saved: it takes over what was read.
    Adopt(String),
    /// Nothing to take over: the editor was cancelled, or a range of hosts was saved, none
    /// of which is the one typed.
    Over,
}

impl SavingHost {
    /// The editor opens for the host kept under `from`, beside the hosts of `known`.
    pub fn new(from: impl Into<String>, known: impl IntoIterator<Item = String>) -> Self {
        Self {
            from: from.into(),
            known: known.into_iter().collect(),
            closed_at: None,
        }
    }

    /// The hosts as they are listed at `now` (milliseconds), and whether the editor is
    /// still open. Anything but [`SavingStep::Waiting`] ends the saving.
    pub fn step<'a>(
        &mut self,
        hosts: impl IntoIterator<Item = &'a str>,
        editor_open: bool,
        now: i64,
    ) -> SavingStep {
        let added: Vec<&str> = hosts
            .into_iter()
            .filter(|key| !self.known.contains(*key))
            .collect();
        match added.as_slice() {
            [] => {}
            [saved] => return SavingStep::Adopt((*saved).to_owned()),
            // Several at once is a range of hosts, none of which is the one typed.
            _ => return SavingStep::Over,
        }
        if editor_open {
            self.closed_at = None;
            return SavingStep::Waiting;
        }
        // Closed without a new host so far: it was cancelled, or the list is still being read.
        let closed_at = *self.closed_at.get_or_insert(now);
        if now - closed_at >= SAVED_HOST_WAIT_MS {
            SavingStep::Over
        } else {
            SavingStep::Waiting
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saving() -> SavingHost {
        SavingHost::new(
            "target:ops@build-01",
            ["ssh:web-01".to_owned(), "ssh:web-02".to_owned()],
        )
    }

    // The TypeScript build has no tests of `useSaveRexHost.ts`; these follow its effect.

    #[test]
    fn the_one_host_that_appears_takes_over() {
        let mut saving = saving();
        assert_eq!(
            saving.step(["ssh:web-01", "ssh:web-02"], true, 0),
            SavingStep::Waiting
        );
        assert_eq!(
            saving.step(["ssh:web-01", "profile:7", "ssh:web-02"], true, 500),
            SavingStep::Adopt("profile:7".into())
        );
    }

    #[test]
    fn several_new_hosts_are_a_range_and_take_nothing_over() {
        let mut saving = saving();
        assert_eq!(
            saving.step(["ssh:web-01", "ssh:a", "ssh:b"], false, 0),
            SavingStep::Over
        );
    }

    #[test]
    fn a_closed_editor_is_waited_on_for_a_while() {
        let mut saving = saving();
        let hosts = ["ssh:web-01", "ssh:web-02"];
        assert_eq!(saving.step(hosts, true, 0), SavingStep::Waiting);
        // Closed: the list may still be read.
        assert_eq!(saving.step(hosts, false, 60_000), SavingStep::Waiting);
        assert_eq!(
            saving.step(hosts, false, 60_000 + SAVED_HOST_WAIT_MS - 1),
            SavingStep::Waiting
        );
        // The host turns up within the wait.
        assert_eq!(
            saving
                .clone()
                .step(["ssh:web-01", "ssh:web-02", "ssh:build-01"], false, 65_000),
            SavingStep::Adopt("ssh:build-01".into())
        );
        assert_eq!(
            saving.step(hosts, false, 60_000 + SAVED_HOST_WAIT_MS),
            SavingStep::Over
        );
    }

    #[test]
    fn an_editor_opened_again_starts_the_wait_anew() {
        let mut saving = saving();
        let hosts = ["ssh:web-01"];
        assert_eq!(saving.step(hosts, false, 0), SavingStep::Waiting);
        assert_eq!(saving.step(hosts, true, 9_000), SavingStep::Waiting);
        assert_eq!(saving.step(hosts, false, 12_000), SavingStep::Waiting);
        assert_eq!(saving.step(hosts, false, 21_999), SavingStep::Waiting);
        assert_eq!(saving.step(hosts, false, 22_000), SavingStep::Over);
    }
}
