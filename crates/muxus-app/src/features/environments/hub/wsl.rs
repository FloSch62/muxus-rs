//! WSL distributions, as they start and stop (the WSL effect of
//! `useEnvironmentDiscovery.ts`): one that runs is read once when it is first seen to,
//! and what was read of one that stopped, was removed or lost its row is dropped.

use std::collections::HashSet;

use muxus_core::api::WslDistribution;
use muxus_ui::gpui_kit::Context;

use super::{EnvironmentsHub, ReadOptions};
use crate::features::environments::model::EnvironmentHost;
use crate::hosts::wsl::{WslFollowed, is_wsl_host_key};

impl EnvironmentsHub {
    /// The distributions as they were just read. `listed` are those that have a row to
    /// list under: the others are left alone. `discover` is the setting that looks for
    /// workloads. What is returned is for whoever keeps the sessions of hosts.
    pub fn follow_wsl(
        &mut self,
        distributions: &[WslDistribution],
        listed: &[EnvironmentHost],
        discover: bool,
        cx: &mut Context<Self>,
    ) -> WslFollowed {
        self.wsl = distributions.to_vec();
        let rows: HashSet<&str> = listed.iter().map(|host| host.key.as_str()).collect();
        let mut followed = WslFollowed::default();
        let mut changed = false;
        for distribution in distributions {
            let host = EnvironmentHost::wsl(&distribution.name);
            if !rows.contains(host.key.as_str()) {
                continue;
            }
            followed.installed.insert(host.key.clone());
            if distribution.running == Some(false) {
                // Nothing it kept running is left, and nothing of it can be read.
                if self.store.get(&host.key).is_some() {
                    self.store.remove(&host.key);
                    changed = true;
                }
                self.wsl_read.remove(&host.key);
                followed.stopped.push(host.key);
                continue;
            }
            // Read once when it is first seen to run; the lists keep it current from there.
            let started = self.wsl_read.get(&host.key) != Some(&discover);
            self.wsl_read.insert(host.key.clone(), discover);
            if discover {
                if started && self.store.get(&host.key).is_none() {
                    self.discover(
                        host,
                        ReadOptions {
                            automatic: true,
                            interactive: false,
                            quiet: false,
                        },
                        cx,
                    );
                }
            } else {
                if self
                    .store
                    .get(&host.key)
                    .is_some_and(|entry| entry.automatic)
                {
                    self.store.remove(&host.key);
                    changed = true;
                }
                if started {
                    followed.read.push(host);
                }
            }
        }
        // A distribution that was removed or has no row any more takes what was known of
        // it along.
        let gone: Vec<String> = self
            .store
            .entries()
            .map(|entry| entry.key().to_string())
            .filter(|key| is_wsl_host_key(key) && !followed.installed.contains(key))
            .collect();
        for key in gone {
            self.store.remove(&key);
            self.wsl_read.remove(&key);
            changed = true;
        }
        if changed {
            cx.notify();
        }
        followed
    }
}
