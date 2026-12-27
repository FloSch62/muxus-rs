//! What the view is doing to each repository (`useSourceControlActivity` in
//! `client/src/components/source-control-actions.ts`), by `<scope key>|<root>`: kept outside
//! the panel, so a push started before the sidebar showed something else still reports how it
//! went, and a half-written commit message is still there when the view comes back.

use std::collections::HashMap;

/// An action that did not work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionFailure {
    pub title: String,
    /// What git said.
    pub output: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// What each repository's slow actions say while they run, in the order they started.
    running: HashMap<String, Vec<String>>,
    failures: HashMap<String, ActionFailure>,
    messages: HashMap<String, String>,
}

pub fn repository_key(scope_key: &str, root: &str) -> String {
    format!("{scope_key}|{root}")
}

impl Activity {
    /// An action is running on the repository.
    pub fn busy(&self, key: &str) -> bool {
        self.running
            .get(key)
            .is_some_and(|labels| !labels.is_empty())
    }

    /// What the action started last says while it runs; quick ones say nothing.
    pub fn progress(&self, key: &str) -> Option<&str> {
        self.running
            .get(key)?
            .iter()
            .rev()
            .find(|label| !label.is_empty())
            .map(String::as_str)
    }

    pub fn failure(&self, key: &str) -> Option<&ActionFailure> {
        self.failures.get(key)
    }

    /// The half-written commit message.
    pub fn message(&self, key: &str) -> &str {
        self.messages.get(key).map_or("", String::as_str)
    }

    pub fn set_message(&mut self, key: &str, message: impl Into<String>) {
        self.messages.insert(key.to_owned(), message.into());
    }

    pub fn dismiss(&mut self, key: &str) {
        self.failures.remove(key);
    }

    pub fn started(&mut self, key: &str, label: &str) {
        self.running
            .entry(key.to_owned())
            .or_default()
            .push(label.to_owned());
    }

    pub fn finished(&mut self, key: &str, label: &str) {
        let Some(labels) = self.running.get_mut(key) else {
            return;
        };
        if let Some(at) = labels.iter().position(|other| other == label) {
            labels.remove(at);
        }
        if labels.is_empty() {
            self.running.remove(key);
        }
    }

    pub fn failed(&mut self, key: &str, failure: Option<ActionFailure>) {
        match failure {
            Some(failure) => self.failures.insert(key.to_owned(), failure),
            None => self.failures.remove(key),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(title: &str) -> ActionFailure {
        ActionFailure {
            title: title.into(),
            output: "fatal: no".into(),
        }
    }

    #[test]
    fn says_what_the_action_started_last_is_doing() {
        let mut activity = Activity::default();
        let key = repository_key("ssh:c1", "/srv/app");
        assert_eq!(key, "ssh:c1|/srv/app");
        assert!(!activity.busy(&key));
        assert_eq!(activity.progress(&key), None);

        activity.started(&key, "Pushing…");
        // A quick action says nothing while it runs.
        activity.started(&key, "");
        assert!(activity.busy(&key));
        assert_eq!(activity.progress(&key), Some("Pushing…"));
        activity.started(&key, "Fetching…");
        assert_eq!(activity.progress(&key), Some("Fetching…"));

        activity.finished(&key, "Fetching…");
        assert_eq!(activity.progress(&key), Some("Pushing…"));
        activity.finished(&key, "Pushing…");
        assert!(activity.busy(&key));
        assert_eq!(activity.progress(&key), None);
        activity.finished(&key, "");
        assert!(!activity.busy(&key));
        // Ending what never started changes nothing.
        activity.finished(&key, "Pulling…");
        assert!(!activity.busy(&key));
        assert!(!activity.busy(&repository_key("local", "/srv/app")));
    }

    #[test]
    fn keeps_a_failure_until_it_is_dismissed_or_the_next_action_works() {
        let mut activity = Activity::default();
        activity.failed("a", Some(failure("Push failed")));
        activity.failed("b", Some(failure("Pull failed")));
        assert_eq!(activity.failure("a"), Some(&failure("Push failed")));
        // An action that works takes the failure before it away.
        activity.failed("a", None);
        assert_eq!(activity.failure("a"), None);
        assert_eq!(activity.failure("b"), Some(&failure("Pull failed")));
        activity.dismiss("b");
        assert_eq!(activity.failure("b"), None);
    }

    #[test]
    fn keeps_the_message_written_for_each_repository() {
        let mut activity = Activity::default();
        assert_eq!(activity.message("a"), "");
        activity.set_message("a", "Fix the probe");
        activity.set_message("b", "");
        assert_eq!(activity.message("a"), "Fix the probe");
        assert_eq!(activity.message("b"), "");
    }
}
