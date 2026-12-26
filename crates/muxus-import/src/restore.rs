//! The conflict-safe restore of a portable connection set
//! (`restoreImportedConnections` / `restoreConnections` in
//! `client/src/data-transfer.ts`), as a plan of store writes.
//!
//! The TypeScript issues the writes as HTTP requests; here the plan lists
//! them in the same order for the backend to apply. ssh_config edits stay
//! sequential: every write atomically rewrites a config file.

use std::collections::{HashMap, HashSet};

use muxus_core::api::{
    HostOrderRequest, HostUpsertRequest, OpenSshMetadataPatch, SavedHostProfile,
    SavedHostProfileInput, SshHostEntry,
};
use muxus_store::prefs::command_buttons::{CommandButton, CommandButtonGroup};
use muxus_store::prefs::state::LocalShellProfileConfig;
use serde::{Deserialize, Serialize};

use crate::command_bars::CommandBarMerge;
use crate::portable::PortableConnections;

/// What happens to an imported host that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictStrategy {
    #[default]
    Keep,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RestoreResult {
    pub added: usize,
    pub updated: usize,
    pub skipped: usize,
}

impl RestoreResult {
    /// `2 added · 1 replaced · 3 kept`, leaving out zero counts.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.added > 0 {
            parts.push(format!("{} added", self.added));
        }
        if self.updated > 0 {
            parts.push(format!("{} replaced", self.updated));
        }
        if self.skipped > 0 {
            parts.push(format!("{} kept", self.skipped));
        }
        parts.join(" · ")
    }
}

/// The hosts Muxus already has, keyed the way imports are matched: ssh_config
/// hosts by every alias, saved hosts by ID. With [`ExistingHosts::with_prefs`]
/// also the saved local shell profiles and the command buttons, which an
/// import of local-shell sessions and button bars is matched against.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExistingHosts {
    /// Alias → (the block's primary alias, its config file).
    ssh_by_alias: HashMap<String, (String, String)>,
    profile_ids: HashSet<String>,
    local_shell_profiles: Vec<LocalShellProfileConfig>,
    command_button_groups: Vec<CommandButtonGroup>,
    command_buttons: Vec<CommandButton>,
}

impl ExistingHosts {
    pub fn new(ssh_hosts: &[SshHostEntry], saved_profiles: &[SavedHostProfile]) -> Self {
        let mut ssh_by_alias = HashMap::new();
        for host in ssh_hosts {
            for alias in &host.aliases {
                ssh_by_alias.insert(alias.clone(), (host.alias.clone(), host.file.clone()));
            }
        }
        Self {
            ssh_by_alias,
            profile_ids: saved_profiles
                .iter()
                .map(|profile| profile.id.clone())
                .collect(),
            ..Self::default()
        }
    }

    /// Add what the preferences hold now: `localShellProfiles`,
    /// `commandButtonGroups` and `commandButtons`.
    pub fn with_prefs(
        mut self,
        local_shell_profiles: &[LocalShellProfileConfig],
        command_button_groups: &[CommandButtonGroup],
        command_buttons: &[CommandButton],
    ) -> Self {
        self.local_shell_profiles = local_shell_profiles.to_vec();
        self.command_button_groups = command_button_groups.to_vec();
        self.command_buttons = command_buttons.to_vec();
        self
    }

    pub fn has_local_shell_profile(&self, id: &str) -> bool {
        self.local_shell_profiles
            .iter()
            .any(|profile| profile.id == id)
    }

    pub fn local_shell_profiles(&self) -> &[LocalShellProfileConfig] {
        &self.local_shell_profiles
    }

    pub fn command_button_groups(&self) -> &[CommandButtonGroup] {
        &self.command_button_groups
    }

    pub fn command_buttons(&self) -> &[CommandButton] {
        &self.command_buttons
    }

    pub fn has_alias(&self, alias: &str) -> bool {
        self.ssh_by_alias.contains_key(alias)
    }

    pub fn has_profile(&self, id: &str) -> bool {
        self.profile_ids.contains(id)
    }
}

/// One write, in the order the restore performs them.
#[derive(Debug, Clone, PartialEq)]
pub enum RestoreStep {
    /// Create or replace a Host block (`POST /api/ssh/config/hosts`), then,
    /// when `metadata` is set, patch the Muxus metadata of `alias`.
    UpsertSshHost {
        request: HostUpsertRequest,
        alias: String,
        metadata: Option<OpenSshMetadataPatch>,
    },
    /// Create or replace a saved host under its ID (`PUT /api/profiles`),
    /// then patch its metadata.
    PutSavedHost {
        input: SavedHostProfileInput,
        metadata: OpenSshMetadataPatch,
    },
    /// Replace the sidebar order (`PUT /api/hosts/order`).
    SetHostOrder(HostOrderRequest),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RestorePlan {
    pub steps: Vec<RestoreStep>,
    /// The counts the user is told once every step succeeded.
    pub result: RestoreResult,
    /// The `localShellProfiles` preference to store once the steps succeeded;
    /// `None` when the import changes none.
    pub local_shell_profiles: Option<Vec<LocalShellProfileConfig>>,
    /// The `commandButtonGroups` and `commandButtons` preferences to store once
    /// the steps succeeded, when button bars are imported.
    pub command_bars: Option<CommandBarMerge>,
}

impl RestorePlan {
    /// `2 added · 1 kept · 3 button groups`, leaving out zero counts.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let hosts = self.result.summary();
        if !hosts.is_empty() {
            parts.push(hosts);
        }
        parts.extend(
            self.command_bars
                .as_ref()
                .and_then(CommandBarMerge::summary),
        );
        parts.join(" · ")
    }
}

/// Saved local shell profiles after an import (`mergeImportedLocalShellProfiles`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LocalShellProfileMerge {
    pub profiles: Vec<LocalShellProfileConfig>,
    pub added: usize,
    pub replaced: usize,
    pub kept: usize,
}

/// Imported local-shell sessions become reusable saved profiles: a profile
/// with a new ID is appended, one that exists is kept or replaced in place.
pub fn merge_imported_local_shell_profiles(
    current: &[LocalShellProfileConfig],
    imported: &[LocalShellProfileConfig],
    conflicts: ConflictStrategy,
) -> LocalShellProfileMerge {
    let mut result = LocalShellProfileMerge {
        profiles: current.to_vec(),
        ..LocalShellProfileMerge::default()
    };
    // The last profile of an ID is the one an import meets, as in a Map.
    let mut index_by_id: HashMap<String, usize> = result
        .profiles
        .iter()
        .enumerate()
        .map(|(index, profile)| (profile.id.clone(), index))
        .collect();
    for profile in imported {
        match index_by_id.get(&profile.id) {
            None => {
                index_by_id.insert(profile.id.clone(), result.profiles.len());
                result.profiles.push(profile.clone());
                result.added += 1;
            }
            Some(_) if conflicts == ConflictStrategy::Keep => result.kept += 1,
            Some(&index) => {
                result.profiles[index] = profile.clone();
                result.replaced += 1;
            }
        }
    }
    result
}

/// Plan restoring `data`: existing hosts are kept or replaced per `conflicts`.
pub fn plan_restore(
    data: &PortableConnections,
    existing: &ExistingHosts,
    conflicts: ConflictStrategy,
) -> RestorePlan {
    let mut plan = RestorePlan::default();

    for host in &data.ssh_hosts {
        let current = existing.ssh_by_alias.get(&host.alias);
        if current.is_some() && conflicts == ConflictStrategy::Keep {
            plan.result.skipped += 1;
            continue;
        }
        let (previous_alias, file) = match current {
            Some((alias, file)) => (Some(alias.clone()), Some(file.clone())),
            None => (None, None),
        };
        plan.steps.push(RestoreStep::UpsertSshHost {
            request: HostUpsertRequest {
                aliases: host.aliases.clone(),
                description: host.description.clone(),
                file,
                options: host.options.clone(),
                previous_alias,
            },
            alias: host.alias.clone(),
            metadata: host.metadata.as_ref().map(|metadata| metadata.to_patch()),
        });
        if current.is_some() {
            plan.result.updated += 1;
        } else {
            plan.result.added += 1;
        }
    }

    for profile in &data.saved_hosts {
        let exists = existing.has_profile(&profile.id);
        if exists && conflicts == ConflictStrategy::Keep {
            plan.result.skipped += 1;
            continue;
        }
        plan.steps.push(RestoreStep::PutSavedHost {
            input: SavedHostProfileInput {
                id: Some(profile.id.clone()),
                name: profile.name.clone(),
                profile: profile.profile.clone(),
            },
            metadata: profile.metadata.to_patch(),
        });
        if exists {
            plan.result.updated += 1;
        } else {
            plan.result.added += 1;
        }
    }

    if conflicts == ConflictStrategy::Replace && !data.host_order.is_empty() {
        plan.steps.push(RestoreStep::SetHostOrder(HostOrderRequest {
            hosts: data.host_order.clone(),
        }));
    }

    if !data.local_shell_profiles.is_empty() {
        let merged = merge_imported_local_shell_profiles(
            &existing.local_shell_profiles,
            &data.local_shell_profiles,
            conflicts,
        );
        plan.result.added += merged.added;
        plan.result.updated += merged.replaced;
        plan.result.skipped += merged.kept;
        if merged.added > 0 || merged.replaced > 0 {
            plan.local_shell_profiles = Some(merged.profiles);
        }
    }
    plan
}
