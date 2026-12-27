//! Applying a reviewed import through the backend (`restoreImportedConnections`
//! in `client/src/transfer-restore.ts`): the hosts Muxus has right now decide
//! what is kept or replaced, then the planned writes run in order. ssh_config
//! edits stay sequential: every write atomically rewrites a config file.
//! Local shell profiles and button groups are preferences: the plan carries
//! them and [`store_imported_prefs`] puts them where the window keeps its own.

use muxus_import::review::ImportReview;
use muxus_import::{ExistingHosts, RestorePlan, RestoreResult, RestoreStep};
use muxus_session::{ApiResult, Backend};
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::command_buttons::{CommandButton, CommandButtonGroup};
use muxus_store::prefs::state::LocalShellProfileConfig;

/// The preferences an import is matched against and merged into: the saved
/// local shell profiles and the command buttons with their groups.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportPrefs {
    pub local_shell_profiles: Vec<LocalShellProfileConfig>,
    pub command_button_groups: Vec<CommandButtonGroup>,
    pub command_buttons: Vec<CommandButton>,
}

impl ImportPrefs {
    pub fn of(prefs: &PrefsState) -> Self {
        Self {
            local_shell_profiles: prefs.local_shell_profiles.clone(),
            command_button_groups: prefs.command_button_groups.clone(),
            command_buttons: prefs.command_buttons.clone(),
        }
    }
}

/// What an import is matched against: every ssh_config alias and every saved
/// host ID, read now, and the given preferences.
pub async fn existing_hosts(backend: &Backend, prefs: &ImportPrefs) -> ApiResult<ExistingHosts> {
    let config = backend.ssh_config().await?;
    let saved = backend.saved_hosts().await?;
    Ok(
        ExistingHosts::new(&config.hosts, &saved.profiles).with_prefs(
            &prefs.local_shell_profiles,
            &prefs.command_button_groups,
            &prefs.command_buttons,
        ),
    )
}

/// Run a plan's writes in order and return its counts.
pub async fn apply_restore_plan(backend: &Backend, plan: &RestorePlan) -> ApiResult<RestoreResult> {
    for step in &plan.steps {
        match step {
            RestoreStep::UpsertSshHost {
                request,
                alias,
                metadata,
            } => {
                backend.upsert_ssh_host(request.clone()).await?;
                if let Some(patch) = metadata {
                    backend
                        .patch_ssh_host_metadata(alias, patch.clone())
                        .await?;
                }
            }
            RestoreStep::PutSavedHost { input, metadata } => {
                let saved = backend.save_saved_host(input.clone()).await?;
                backend
                    .patch_saved_host_metadata(&saved.id, metadata.clone())
                    .await?;
            }
            RestoreStep::SetHostOrder(order) => backend.put_host_order(order.clone()).await?,
        }
    }
    Ok(plan.result)
}

/// Import the selected sessions and button bars of a review: plan against
/// what Muxus has now, then write the hosts. `None` when nothing is selected.
/// The plan that was applied comes back for its counts and for
/// [`store_imported_prefs`].
pub async fn import_reviewed(
    backend: &Backend,
    review: &ImportReview,
    prefs: &ImportPrefs,
) -> ApiResult<Option<RestorePlan>> {
    let existing = existing_hosts(backend, prefs).await?;
    match review.plan(&existing) {
        Some(plan) => {
            apply_restore_plan(backend, &plan).await?;
            Ok(Some(plan))
        }
        None => Ok(None),
    }
}

/// Put the local shell profiles and button groups of an applied plan into the
/// preferences. Whether anything changed (and so needs saving).
pub fn store_imported_prefs(plan: &RestorePlan, prefs: &mut PrefsState) -> bool {
    let mut changed = false;
    if let Some(profiles) = &plan.local_shell_profiles {
        prefs.local_shell_profiles.clone_from(profiles);
        changed = true;
    }
    if let Some(bars) = &plan.command_bars {
        prefs
            .command_button_groups
            .clone_from(&bars.command_button_groups);
        prefs.command_buttons.clone_from(&bars.command_buttons);
        changed = true;
    }
    changed
}

#[cfg(test)]
mod tests {
    use muxus_import::review::ImportVendor;
    use muxus_import::{ConflictStrategy, ImportedSshStorage};
    use muxus_session::{BackendOptions, RuntimeChoice};

    use super::*;

    const MOBAXTERM: &str = "[Bookmarks]
SubRep=Production\\Europe
Prod SSH=#109#0%prod.example.com%2222%deploy%%rest
Desk=#91#4%desk.example.com%3389%admin%0

[Bookmarks_1]
SubRep=Lab
Key box=#109#0%key.example.com%22%root%3%rest
";

    /// Import without preferences to match; the counts.
    async fn import(backend: &Backend, review: &ImportReview) -> ApiResult<Option<RestoreResult>> {
        let plan = import_reviewed(backend, review, &ImportPrefs::default()).await?;
        Ok(plan.map(|plan| plan.result))
    }

    const SECURECRT: &str = r#"<VanDyke>
  <key name="Sessions">
    <key name="Looking glass">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Telnet</string>
      <string name="Hostname">lg.example.test</string>
      <string name="User Button Bar Name">Tools</string>
    </key>
    <key name="Bash">
      <dword name="Is Session">1</dword>
      <string name="Protocol Name">Local Shell</string>
      <string name="Shell Path">/bin/bash</string>
    </key>
  </key>
  <key name="ButtonBarV5">
    <array name="Tools"><string>SEND,date\r,date,,,0,1,</string></array>
  </key>
</VanDyke>"#;

    struct Sandbox {
        runtime: tokio::runtime::Runtime,
        backend: Backend,
        _scratch: tempfile::TempDir,
    }

    fn sandbox() -> Sandbox {
        let scratch = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let home = scratch.path().join("home");
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
        options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
        let backend = runtime.block_on(Backend::start(options)).unwrap();
        Sandbox {
            runtime,
            backend,
            _scratch: scratch,
        }
    }

    fn review(storage: ImportedSshStorage, conflicts: ConflictStrategy) -> ImportReview {
        let mut review =
            ImportReview::from_content(ImportVendor::MobaXterm, MOBAXTERM, "MobaXterm.ini")
                .unwrap();
        review.ssh_storage = storage;
        review.conflicts = conflicts;
        review
    }

    #[test]
    fn imports_into_muxus_app_data_and_keeps_existing_hosts_on_a_second_run() {
        let sandbox = sandbox();
        let backend = &sandbox.backend;
        let first = sandbox
            .runtime
            .block_on(import(
                backend,
                &review(ImportedSshStorage::Muxus, ConflictStrategy::Keep),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(first.added, 3);
        assert_eq!(
            ImportVendor::MobaXterm.import_complete_message(&first),
            "MobaXterm import complete — 3 added."
        );
        let saved = sandbox.runtime.block_on(backend.saved_hosts()).unwrap();
        let mut names: Vec<String> = saved.profiles.iter().map(|p| p.name.clone()).collect();
        names.sort();
        assert_eq!(names, ["Desk", "Key box", "Prod SSH"]);
        let prod = saved
            .profiles
            .iter()
            .find(|profile| profile.name == "Prod SSH")
            .unwrap();
        assert_eq!(prod.metadata.group.as_deref(), Some("Production/Europe"));
        // ssh_config stays untouched with Muxus storage.
        let config = sandbox.runtime.block_on(backend.ssh_config()).unwrap();
        assert!(config.hosts.is_empty());

        let existing = sandbox
            .runtime
            .block_on(existing_hosts(backend, &ImportPrefs::default()))
            .unwrap();
        let again = review(ImportedSshStorage::Muxus, ConflictStrategy::Keep);
        assert_eq!(again.conflicting_count(&existing), 3);
        let kept = sandbox
            .runtime
            .block_on(import(backend, &again))
            .unwrap()
            .unwrap();
        assert_eq!((kept.added, kept.updated, kept.skipped), (0, 0, 3));
        let replaced = sandbox
            .runtime
            .block_on(import(
                backend,
                &review(ImportedSshStorage::Muxus, ConflictStrategy::Replace),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(replaced.updated, 3);
        assert_eq!(
            ImportVendor::MobaXterm.import_complete_message(&replaced),
            "MobaXterm import complete — 3 replaced."
        );
        sandbox.runtime.block_on(backend.shutdown());
    }

    #[test]
    fn writes_ssh_hosts_into_the_openssh_config_with_their_folders() {
        let sandbox = sandbox();
        let backend = &sandbox.backend;
        let mut review = review(ImportedSshStorage::Openssh, ConflictStrategy::Keep);
        // Only the SSH sessions.
        let desk = review
            .sessions()
            .iter()
            .find(|session| session.name() == "Desk")
            .unwrap()
            .id()
            .to_owned();
        review.toggle(&desk);
        assert_eq!(review.import_label(), "Import 2 sessions");
        let result = sandbox
            .runtime
            .block_on(import(backend, &review))
            .unwrap()
            .unwrap();
        assert_eq!(result.added, 2);
        let config = sandbox.runtime.block_on(backend.ssh_config()).unwrap();
        let prod = config
            .hosts
            .iter()
            .find(|host| host.resolved.hostname == "prod.example.com")
            .expect("the Host block was written");
        assert_eq!(prod.resolved.port, 2222);
        assert_eq!(prod.resolved.user.as_deref(), Some("deploy"));
        assert_eq!(
            prod.metadata.as_ref().and_then(|m| m.group.as_deref()),
            Some("Production/Europe")
        );
        assert!(
            sandbox
                .runtime
                .block_on(backend.saved_hosts())
                .unwrap()
                .profiles
                .is_empty()
        );

        // Nothing selected: nothing to do.
        let mut none = review.clone();
        none.toggle_all();
        none.toggle_all();
        if none.all_selected() {
            none.toggle_all();
        }
        assert_eq!(
            sandbox.runtime.block_on(import(backend, &none)).unwrap(),
            None
        );
        sandbox.runtime.block_on(backend.shutdown());
    }
    #[test]
    fn local_shells_and_button_bars_go_into_the_preferences() {
        let sandbox = sandbox();
        let backend = &sandbox.backend;
        let review =
            ImportReview::from_content(ImportVendor::SecureCrt, SECURECRT, "export.xml").unwrap();
        let mut prefs = PrefsState::default();
        let plan = sandbox
            .runtime
            .block_on(import_reviewed(backend, &review, &ImportPrefs::of(&prefs)))
            .unwrap()
            .unwrap();
        assert_eq!(
            ImportVendor::SecureCrt.plan_complete_message(&plan),
            "SecureCRT import complete — 2 added · 1 button group."
        );
        assert!(store_imported_prefs(&plan, &mut prefs));
        assert_eq!(prefs.local_shell_profiles.len(), 1);
        assert_eq!(prefs.local_shell_profiles[0].name, "Bash");
        assert_eq!(prefs.local_shell_profiles[0].shell, "/bin/bash");
        let group = prefs.command_button_groups.last().unwrap().clone();
        assert_eq!(group.name, "Tools");
        assert_eq!(prefs.command_buttons.len(), 1);
        assert_eq!(prefs.command_buttons[0].command, "date");
        assert_eq!(
            prefs.command_buttons[0].group_id.as_deref(),
            Some(group.id.as_str())
        );
        // The Telnet host shows the group its bar became.
        let saved = sandbox.runtime.block_on(backend.saved_hosts()).unwrap();
        assert_eq!(saved.profiles.len(), 1);
        assert_eq!(
            saved.profiles[0].metadata.command_button_group.as_deref(),
            Some(group.id.as_str())
        );

        // A second run keeps all of it and changes no preference.
        let again = sandbox
            .runtime
            .block_on(import_reviewed(backend, &review, &ImportPrefs::of(&prefs)))
            .unwrap()
            .unwrap();
        assert_eq!((again.result.added, again.result.skipped), (0, 2));
        let before = prefs.clone();
        store_imported_prefs(&again, &mut prefs);
        assert_eq!(prefs, before);
        sandbox.runtime.block_on(backend.shutdown());
    }
}
