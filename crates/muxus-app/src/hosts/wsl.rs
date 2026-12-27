//! WSL distributions among the hosts: the rows that stand for one, where each is filed,
//! and whether it runs. Port of what `client/src/wsl-hosts.ts` knows of the list of
//! distributions, of `client/src/wsl-host-placement.ts`, and of the pure parts of
//! `client/src/local-shell-launchers.ts`. The keys are in [`super::host_sessions`].

use std::collections::{BTreeSet, HashSet};

use indexmap::IndexMap;
use muxus_core::api::WslDistribution;
use muxus_core::environments::is_kept_target;
use muxus_core::protocol::WslSessionInfo;
use muxus_core::wsl::{wsl_distribution_of, wsl_windows_path};
use muxus_local::profile::{opens_wsl_distribution, wsl_shell_profile};
use muxus_session::environments::EnvironmentSource;
use muxus_store::prefs::state::{LocalShellProfileConfig, WslHostPlacement};

use crate::features::environments::model::EnvironmentHost;
use crate::features::settings::texts::wsl_state_label;
use crate::hosts::managed::{ManagedHost, wsl_managed_hosts};
use crate::model::SessionProfile;
use crate::sidebar::folder_mutations::FolderMove;
use crate::state::tabs::{TabPatch, TabsState, TerminalTab, WslHome};

pub use crate::hosts::host_sessions::{is_wsl_host_key, wsl_host_key};

/// The launchers that stand for a WSL distribution in a list, by their id: for each
/// installed distribution the first one that opens it in its login shell. What the
/// distribution keeps running is listed beneath that row (`wslLauncherHosts`).
pub fn wsl_launcher_hosts(
    launchers: &[LocalShellProfileConfig],
    distributions: &[WslDistribution],
) -> IndexMap<String, EnvironmentHost> {
    let name_of = |wanted: &str| {
        let wanted = wanted.to_lowercase();
        distributions
            .iter()
            .rev()
            .find(|distribution| distribution.name.to_lowercase() == wanted)
            .map(|distribution| distribution.name.as_str())
    };
    let mut hosts = IndexMap::new();
    let mut taken: Vec<&str> = Vec::new();
    for launcher in launchers {
        let Some(name) = wsl_distribution_of(Some(&launcher.shell), &launcher.args)
            .as_deref()
            .and_then(name_of)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        if taken.contains(&name) {
            continue;
        }
        taken.push(name);
        hosts.insert(launcher.id.clone(), EnvironmentHost::wsl(name));
    }
    hosts
}

/// What the backend last said of a distribution, whatever case its name is written in
/// (`knownWslDistribution`).
pub fn known_wsl_distribution<'a>(
    distributions: &'a [WslDistribution],
    name: &str,
) -> Option<&'a WslDistribution> {
    let wanted = name.to_lowercase();
    distributions
        .iter()
        .find(|distribution| distribution.name.to_lowercase() == wanted)
}

/// Whether a distribution runs, as far as is known; one WSL did not speak of is taken to
/// (`wslRunning`).
pub fn wsl_running(distributions: &[WslDistribution], name: &str) -> bool {
    known_wsl_distribution(distributions, name)
        .is_some_and(|distribution| distribution.running != Some(false))
}

/// Where what a distribution runs and keeps is read (`environmentSource` for a host that is
/// one): through WSL while it runs. A stopped one is started only for something a person
/// asked for, never to look into it.
pub fn wsl_source(
    distributions: &[WslDistribution],
    distribution: &str,
    interactive: bool,
) -> Option<EnvironmentSource> {
    (interactive || wsl_running(distributions, distribution))
        .then(|| EnvironmentSource::wsl(distribution))
}

/// What a tab learns when its shell is ready in a WSL distribution (`ready.wsl` in
/// `terminal-session.ts`): which distribution it is in and the home folder there, and the
/// folder it starts in until its shell reports one; some never do. A terminal a server keeps
/// is wherever it was left, which its server tells. Returns whether the tab changed.
pub fn wsl_session_ready(tabs: &mut TabsState, tab_id: &str, wsl: &WslSessionInfo) -> bool {
    let Some(tab) = tabs.tab(tab_id) else {
        return false;
    };
    let kept = matches!(
        &tab.profile,
        Some(SessionProfile::Local(profile)) if is_kept_target(profile.environment.as_ref())
    );
    let nowhere = tab.terminal_cwd.as_deref().is_none_or(str::is_empty);
    let cwd = (nowhere && !kept).then(|| wsl_windows_path(&wsl.cwd, &wsl.distribution));
    tabs.update(
        tab_id,
        TabPatch {
            wsl: Some(Some(WslHome {
                distribution: wsl.distribution.clone(),
                home: wsl.home.clone(),
            })),
            terminal_cwd: cwd.map(Some),
            ..Default::default()
        },
    )
}

/// The folder a terminal reports, as the window keeps it (`followCwd`): this computer's
/// files are known by their Windows paths, those in WSL too.
pub fn followed_cwd(tab: &TerminalTab, reported: &str) -> String {
    match &tab.wsl {
        Some(wsl) if reported.starts_with('/') => wsl_windows_path(reported, &wsl.distribution),
        _ => reported.to_string(),
    }
}

/// The folder its server tells for a terminal (`terminal-cwd` in `terminal-session.ts`): a
/// shell in a tmux pane seldom reports its folder, and tmux knows it all the same. An
/// absolute path is followed as one the shell reports is ([`followed_cwd`]); anything else
/// is no folder to be in. Returns whether the tab changed.
pub fn follow_server_cwd(tabs: &mut TabsState, tab_id: &str, told: &str) -> bool {
    if !told.starts_with('/') {
        return false;
    }
    let Some(tab) = tabs.tab(tab_id) else {
        return false;
    };
    let cwd = followed_cwd(tab, told);
    if tab.terminal_cwd.as_deref() == Some(cwd.as_str()) {
        return false;
    }
    tabs.update(
        tab_id,
        TabPatch {
            terminal_cwd: Some(Some(cwd)),
            ..Default::default()
        },
    )
}

/// Whether a distribution runs, in a few words; none when WSL did not say.
pub fn wsl_distribution_state(distribution: &WslDistribution) -> Option<String> {
    wsl_state_label(
        distribution.running,
        distribution.kept,
        distribution.sessions,
    )
}

/// Whether the distribution a WSL host stands for runs, in a few words; none for any
/// other host (`useWslHostState`).
pub fn wsl_host_state(distributions: &[WslDistribution], host: &ManagedHost) -> Option<String> {
    let entry = host.wsl_entry()?;
    wsl_distribution_state(known_wsl_distribution(distributions, &entry.name)?)
}

/// A profile as the preferences keep it, from the shape the launch of a distribution is
/// made in.
pub fn stored_shell_profile(
    profile: muxus_local::profile::LocalShellProfileConfig,
) -> LocalShellProfileConfig {
    LocalShellProfileConfig {
        id: profile.id,
        name: profile.name,
        shell: profile.shell,
        args: profile.args,
        cwd: profile.cwd,
        startup_command: profile.startup_command,
    }
}

/// The installed distributions no saved profile covers yet, each as the launcher that
/// opens it, when they are listed at all (`useWslShellProfiles`).
pub fn wsl_shell_launchers(
    saved: &[LocalShellProfileConfig],
    show_wsl: bool,
    distributions: &[WslDistribution],
) -> Vec<LocalShellProfileConfig> {
    if !show_wsl {
        return Vec::new();
    }
    distributions
        .iter()
        .filter(|distribution| {
            !saved.iter().any(|profile| {
                opens_wsl_distribution(
                    Some(&profile.shell),
                    Some(&profile.args),
                    &distribution.name,
                )
            })
        })
        .map(|distribution| stored_shell_profile(wsl_shell_profile(distribution)))
        .collect()
}

/// What the lists of hosts know of WSL: the installed distributions as they were last
/// read, the launchers of this computer's shells, the rows that stand for a distribution
/// and what is asked of one right now (`useWslStore`, `useLocalShellLaunchers`,
/// `useWslManagedHosts` and `useWslActionPending`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WslListing {
    pub distributions: Vec<WslDistribution>,
    /// The saved profiles, then the distributions listed automatically.
    pub launchers: Vec<LocalShellProfileConfig>,
    /// Those of them that are no saved profile.
    pub automatic: Vec<LocalShellProfileConfig>,
    /// The launchers that stand for a distribution, by their id.
    pub launcher_hosts: IndexMap<String, EnvironmentHost>,
    /// The distributions as hosts of the lists.
    pub hosts: Vec<ManagedHost>,
    /// The distributions being started or stopped, by their name in lower case.
    pub pending: BTreeSet<String>,
}

impl WslListing {
    pub fn new(
        saved: &[LocalShellProfileConfig],
        show_wsl: bool,
        distributions: &[WslDistribution],
        placement: &IndexMap<String, WslHostPlacement>,
        pending: &BTreeSet<String>,
    ) -> Self {
        let automatic = wsl_shell_launchers(saved, show_wsl, distributions);
        let launchers: Vec<LocalShellProfileConfig> =
            saved.iter().chain(&automatic).cloned().collect();
        let launcher_hosts = wsl_launcher_hosts(&launchers, distributions);
        let hosts = wsl_managed_hosts(&launchers, &launcher_hosts, placement, &automatic);
        Self {
            distributions: distributions.to_vec(),
            launchers,
            automatic,
            launcher_hosts,
            hosts,
            pending: pending.clone(),
        }
    }

    /// What was last said of a distribution.
    pub fn distribution(&self, name: &str) -> Option<&WslDistribution> {
        known_wsl_distribution(&self.distributions, name)
    }

    /// The distribution a host of the lists stands for; none for any other host.
    pub fn distribution_of(&self, host: &ManagedHost) -> Option<&WslDistribution> {
        self.distribution(&host.wsl_entry()?.name)
    }

    /// The installed distribution a launcher starts, whether or not it stands for it
    /// (`useWslDistribution`).
    pub fn distribution_started_by(
        &self,
        launcher: &LocalShellProfileConfig,
    ) -> Option<&WslDistribution> {
        self.distributions.iter().find(|distribution| {
            opens_wsl_distribution(
                Some(&launcher.shell),
                Some(&launcher.args),
                &distribution.name,
            )
        })
    }

    /// The host of the lists a launcher stands for.
    pub fn host_of_launcher(&self, launcher_id: &str) -> Option<&ManagedHost> {
        let key = &self.launcher_hosts.get(launcher_id)?.key;
        self.hosts.iter().find(|host| &host.key() == key)
    }

    /// The keys of the distributions that have a row of their own.
    pub fn keys(&self) -> HashSet<String> {
        self.hosts.iter().map(ManagedHost::key).collect()
    }

    /// Whether a distribution is being started or stopped (`useWslActionPending`).
    pub fn is_pending(&self, name: &str) -> bool {
        self.pending.contains(&name.to_lowercase())
    }

    /// A WSL host whose distribution does not run: what it kept is gone, and nothing of
    /// it can be read (`stopped` of `HostRow.tsx`).
    pub fn is_stopped(&self, host: &ManagedHost) -> bool {
        host.wsl_entry().is_some()
            && self
                .distribution_of(host)
                .is_none_or(|distribution| distribution.running != Some(true))
    }

    /// Whether the distribution of a host runs, in a few words.
    pub fn host_state(&self, host: &ManagedHost) -> Option<String> {
        wsl_host_state(&self.distributions, host)
    }
}

/// What following the distributions asks of whoever keeps the sessions of hosts
/// (`useRexHostsStore` in the WSL effect of `useEnvironmentDiscovery`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WslFollowed {
    /// The keys of the distributions that have a row. What is known of any other
    /// distribution goes: it was removed, or has no row any more (`forget`).
    pub installed: BTreeSet<String>,
    /// The keys of those that are stopped: nothing they kept running is left, and nothing
    /// of them can be read (`stopped`, and their link is offline).
    pub stopped: Vec<String>,
    /// Those first seen to run while workloads are not looked for: only their sessions
    /// are read (`refreshRex`).
    pub read: Vec<EnvironmentHost>,
}

/// The stop of a distribution, asked before it is done (`useWslActions`): title, what it
/// means and the button.
pub fn wsl_stop_question(name: &str) -> (String, &'static str, &'static str) {
    (
        format!("Stop \u{201c}{name}\u{201d}?"),
        "Every terminal, program and container running in this WSL distribution ends. Its files are kept.",
        "Stop",
    )
}

/// What the button of a distribution's row says (`WslRunAction.tsx`): none while WSL has
/// not said whether it runs.
pub fn wsl_run_label(distribution: &WslDistribution, pending: bool) -> Option<String> {
    let name = &distribution.name;
    let running = distribution.running == Some(true);
    if pending {
        return Some(format!(
            "{} {name}",
            if running { "Stopping" } else { "Starting" }
        ));
    }
    distribution.running?;
    Some(if running {
        format!("Stop {name}")
    } else {
        format!("Start {name} and keep it running")
    })
}

/// `[shell || 'Automatic shell', ...args].join(' ')`.
pub fn launcher_command_line(launcher: &LocalShellProfileConfig) -> String {
    let shell = if launcher.shell.is_empty() {
        "Automatic shell"
    } else {
        launcher.shell.as_str()
    };
    std::iter::once(shell)
        .chain(launcher.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// What hovering a launcher's row says: whether its distribution runs, and its command
/// line (`LauncherRow`).
pub fn launcher_tooltip(
    launcher: &LocalShellProfileConfig,
    distribution: Option<&WslDistribution>,
) -> String {
    let command_line = launcher_command_line(launcher);
    match distribution.and_then(wsl_distribution_state) {
        Some(state) => format!("{state} \u{b7} {command_line}"),
        None => command_line,
    }
}

/// What to change of where a distribution is filed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WslHostPlacementChange {
    /// `Some(None)` lifts it out of every folder.
    pub group: Option<Option<String>>,
    pub sort_order: Option<f64>,
}

/// File WSL distributions among the hosts. A saved host keeps its folder and its place in
/// its own record; a distribution is installed, not saved, so these are kept with the
/// preferences of this computer, by its host key (`placeWslHosts`). Says whether
/// anything was asked for.
pub fn place_wsl_hosts(
    placement: &mut IndexMap<String, WslHostPlacement>,
    changes: &[(String, WslHostPlacementChange)],
) -> bool {
    for (key, change) in changes {
        let mut placed = placement.get(key).cloned().unwrap_or_default();
        match &change.group {
            Some(None) => placed.group = None,
            Some(Some(group)) => placed.group = Some(group.clone()),
            None => {}
        }
        if let Some(sort_order) = change.sort_order {
            placed.sort_order = Some(sort_order);
        }
        if placed.group.is_some() || placed.sort_order.is_some() {
            placement.insert(key.clone(), placed);
        } else {
            placement.shift_remove(key);
        }
    }
    !changes.is_empty()
}

/// The places of the distributions in one order of sibling hosts, each given as its key
/// and whether it is a distribution. The saved hosts among them are numbered by the
/// server, 0 upwards in the order sent; a distribution takes a number between those of
/// its saved neighbours, so the two sort into the order given without the server knowing
/// of it (`wslSortOrders`).
pub fn wsl_sort_orders(order: &[(String, bool)]) -> Vec<(String, f64)> {
    let mut orders = Vec::new();
    let mut saved = 0.0;
    let mut run: Vec<&str> = Vec::new();
    let mut settle = |run: &mut Vec<&str>, saved: f64| {
        let count = run.len() as f64;
        for (index, key) in run.drain(..).enumerate() {
            orders.push((
                key.to_string(),
                saved - 1.0 + (index as f64 + 1.0) / (count + 1.0),
            ));
        }
    };
    for (key, wsl) in order {
        if *wsl {
            run.push(key);
            continue;
        }
        settle(&mut run, saved);
        saved += 1.0;
    }
    settle(&mut run, saved);
    orders
}

/// The folders only the preferences know of, for pickers: those created and still empty,
/// and those a distribution is filed in, which no saved host names (`usePreferenceFolders`).
pub fn preference_folders(
    empty_folders: &[String],
    placement: &IndexMap<String, WslHostPlacement>,
) -> Vec<String> {
    empty_folders
        .iter()
        .cloned()
        .chain(placement.values().filter_map(|placed| placed.group.clone()))
        .collect()
}

/// What a folder operation changes of the distributions it touches: their folder is kept
/// with the preferences, and nothing is sent for them (`useApplyFolderMoves`).
pub fn wsl_folder_changes(moves: &[FolderMove]) -> Vec<(String, WslHostPlacementChange)> {
    moves
        .iter()
        .filter(|item| !item.host.is_saved())
        .map(|item| {
            (
                item.host.key(),
                WslHostPlacementChange {
                    group: Some(item.group.clone()),
                    sort_order: None,
                },
            )
        })
        .collect()
}

/// What an order of sibling hosts changes of the distributions among them (`commitOrder`).
pub fn wsl_order_changes(hosts: &[ManagedHost]) -> Vec<(String, WslHostPlacementChange)> {
    let order: Vec<(String, bool)> = hosts
        .iter()
        .map(|host| (host.key(), !host.is_saved()))
        .collect();
    wsl_sort_orders(&order)
        .into_iter()
        .map(|(key, sort_order)| {
            (
                key,
                WslHostPlacementChange {
                    group: None,
                    sort_order: Some(sort_order),
                },
            )
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;
    use std::time::Instant;

    use muxus_store::prefs::state::SidebarHostGrouping;

    use super::*;
    use crate::hosts::managed::{
        best_managed_host_match, group_listed_hosts, managed_host_address,
        managed_host_copy_command, managed_host_display_name, managed_host_key, managed_host_ref,
        managed_host_supports_sftp, wsl_managed_hosts,
    };
    use crate::hosts::organization::DropEdge;
    use crate::hosts::sections::{can_drop_on_section, host_sections};
    use crate::hosts::test_support::{ROOT, ssh_host_with};
    use crate::hosts::tree::{
        BuildOptions, FileGroups, HostTree, RowNode, UNFILED_KEY, UNPLACED_KEY, build_host_tree,
        flatten_visible_tree,
    };
    use crate::hosts::views::{HostListOptions, build_host_list_tree, build_host_scope_tree};
    use crate::model::{SessionProfile, SshHostEntry};
    use crate::sidebar::folder_mutations::{
        delete_folder_plan, folder_rewrite_plan, move_hosts_plan,
    };
    use crate::sidebar::tree_dnd::{DragSource, DraggedHost, DropTarget, can_drop, target_path};
    use crate::state::session_actions::{LaunchGuard, connect_managed_host, session_set_entry};
    use crate::state::tabs::{IdGen, TabsState};

    const OTHER: &str = "/home/test/.ssh/lab.conf";

    fn ssh(alias: &str, group: Option<&str>, sort_order: Option<i64>, file: &str) -> SshHostEntry {
        SshHostEntry {
            file: file.into(),
            ..ssh_host_with(alias, group, sort_order)
        }
    }

    fn host(alias: &str, group: Option<&str>) -> SshHostEntry {
        ssh(alias, group, None, ROOT)
    }

    pub(crate) fn launcher(id: &str, name: &str, args: &[&str]) -> LocalShellProfileConfig {
        shell_launcher(id, name, args, "wsl.exe")
    }

    fn shell_launcher(id: &str, name: &str, args: &[&str], shell: &str) -> LocalShellProfileConfig {
        LocalShellProfileConfig {
            id: id.into(),
            name: name.into(),
            shell: shell.into(),
            args: args.iter().map(|argument| argument.to_string()).collect(),
            cwd: String::new(),
            startup_command: String::new(),
        }
    }

    pub(crate) fn distribution(name: &str, running: Option<bool>) -> WslDistribution {
        WslDistribution {
            name: name.into(),
            is_default: false,
            running,
            kept: None,
            sessions: None,
            icon: None,
        }
    }

    fn automatic() -> Vec<LocalShellProfileConfig> {
        vec![
            launcher("wsl:Containerlab", "Containerlab", &["-d", "Containerlab"]),
            launcher("wsl:Ubuntu", "Ubuntu", &["-d", "Ubuntu"]),
        ]
    }

    fn installed() -> Vec<WslDistribution> {
        vec![
            distribution("Containerlab", None),
            distribution("Ubuntu", None),
        ]
    }

    fn placed(group: Option<&str>, sort_order: Option<f64>) -> WslHostPlacement {
        WslHostPlacement {
            group: group.map(Into::into),
            sort_order,
        }
    }

    fn placement(entries: &[(&str, WslHostPlacement)]) -> IndexMap<String, WslHostPlacement> {
        entries
            .iter()
            .map(|(key, placed)| (key.to_string(), placed.clone()))
            .collect()
    }

    pub(crate) fn distributions(entries: &[(&str, WslHostPlacement)]) -> Vec<ManagedHost> {
        let automatic = automatic();
        wsl_managed_hosts(
            &automatic,
            &wsl_launcher_hosts(&automatic, &installed()),
            &placement(entries),
            &automatic,
        )
    }

    fn tree(hosts: &[SshHostEntry], wsl: &[ManagedHost]) -> HostTree {
        build_host_tree(
            &group_listed_hosts(
                hosts,
                &[],
                &[ROOT.into(), OTHER.into()],
                Some(ROOT),
                "",
                wsl,
            ),
            &BuildOptions {
                file_groups: FileGroups::Merged,
                ..Default::default()
            },
        )
    }

    /// The rows as the list reads top to bottom: a folder as `[name]`, a host indented by
    /// its depth.
    fn rows_of(built: &HostTree, unfolded: bool) -> Vec<String> {
        flatten_visible_tree(built, &|_| unfolded, &|_| None)
            .iter()
            .map(|row| {
                let indent = "  ".repeat(row.depth);
                match &row.node {
                    RowNode::Host { host, .. } => {
                        format!("{indent}{}", managed_host_display_name(host))
                    }
                    RowNode::Session(_) => format!("{indent}[]"),
                    node => format!("{indent}[{}]", node.label()),
                }
            })
            .collect()
    }

    fn rows(built: &HostTree) -> Vec<String> {
        rows_of(built, true)
    }

    fn root_keys(built: &HostTree) -> Vec<&str> {
        built
            .roots
            .iter()
            .map(|root| built.container_key(*root))
            .collect()
    }

    // --- tests/unit/client/wsl-hosts.test.ts, the cases of what is kept here ---------------

    #[test]
    fn a_distribution_is_read_only_while_it_runs() {
        let known = [
            WslDistribution {
                is_default: true,
                ..distribution("Containerlab", Some(true))
            },
            distribution("Ubuntu", Some(false)),
            distribution("Debian", None),
        ];
        assert!(wsl_running(&known, "containerlab"));
        assert!(!wsl_running(&known, "Ubuntu"));
        // WSL did not say: it is taken to run.
        assert!(wsl_running(&known, "Debian"));
        assert!(!wsl_running(&known, "Fedora"));
        assert!(!wsl_running(&[], "Containerlab"));
    }

    #[test]
    fn the_rows_that_stand_for_a_distribution_are_the_first_launchers_that_open_each_one_in_its_login_shell_as_its_own_user()
     {
        let hosts = wsl_launcher_hosts(
            &[
                shell_launcher("pwsh", "PowerShell", &[], "pwsh.exe"),
                launcher("top", "Lab top", &["-d", "Containerlab", "--exec", "top"]),
                launcher("root", "Lab as root", &["-d", "containerlab", "-u", "root"]),
                launcher("gone", "Debian", &["-d", "Debian"]),
                launcher("auto-lab", "Containerlab", &["-d", "Containerlab"]),
                launcher("auto-ubuntu", "Ubuntu", &["-d", "Ubuntu"]),
                launcher("default", "WSL", &[]),
            ],
            &installed(),
        );
        // One that runs a command there, or enters as another user, is something in the
        // distribution.
        assert_eq!(
            hosts.into_iter().collect::<Vec<_>>(),
            [
                ("auto-lab".to_string(), EnvironmentHost::wsl("Containerlab")),
                ("auto-ubuntu".to_string(), EnvironmentHost::wsl("Ubuntu")),
            ]
        );
        let first = wsl_launcher_hosts(
            &[
                launcher("a", "Lab", &["-d", "CONTAINERLAB", "--cd", "~"]),
                launcher("b", "Lab 2", &["-d", "Containerlab"]),
            ],
            &installed(),
        );
        assert_eq!(first.keys().collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn a_row_says_in_a_few_words_whether_its_distribution_runs() {
        let [lab, _] = &distributions(&[])[..] else {
            panic!("two distributions");
        };
        assert_eq!(wsl_host_state(&[], lab), None);
        assert_eq!(
            wsl_host_state(&[distribution("containerlab", Some(false))], lab).as_deref(),
            Some("Stopped")
        );
        let kept = WslDistribution {
            sessions: Some(3),
            ..distribution("Containerlab", Some(true))
        };
        assert_eq!(
            wsl_host_state(&[kept], lab).as_deref(),
            Some("Kept running for its 3 sessions")
        );
        // WSL did not say whether it runs.
        assert_eq!(wsl_host_state(&installed(), lab), None);
        let saved = ManagedHost::ssh(host("web-01", None));
        assert_eq!(
            wsl_host_state(&[distribution("web-01", Some(true))], &saved),
            None
        );
    }

    #[test]
    fn the_lists_know_the_distributions_their_rows_and_what_is_asked_of_one() {
        let saved = [
            launcher("mine", "Lab", &["-d", "Containerlab"]),
            launcher("root", "Lab as root", &["-d", "Containerlab", "-u", "root"]),
        ];
        let known = [
            distribution("Containerlab", Some(false)),
            WslDistribution {
                kept: Some(true),
                ..distribution("Ubuntu", Some(true))
            },
        ];
        let pending = BTreeSet::from(["ubuntu".to_string()]);
        let listing = WslListing::new(&saved, true, &known, &IndexMap::new(), &pending);
        assert_eq!(
            listing
                .launchers
                .iter()
                .map(|launcher| launcher.name.as_str())
                .collect::<Vec<_>>(),
            ["Lab", "Lab as root", "Ubuntu"]
        );
        assert_eq!(listing.automatic.len(), 1);
        assert_eq!(
            listing.launcher_hosts.keys().collect::<Vec<_>>(),
            ["mine", "wsl:Ubuntu"]
        );
        let [lab, ubuntu] = &listing.hosts[..] else {
            panic!("two hosts");
        };
        assert_eq!(listing.host_of_launcher("mine"), Some(lab));
        assert_eq!(listing.host_of_launcher("root"), None);
        assert_eq!(
            listing.keys(),
            HashSet::from(["wsl:containerlab".to_string(), "wsl:ubuntu".to_string()])
        );
        assert!(listing.is_stopped(lab));
        assert!(!listing.is_stopped(ubuntu));
        assert!(!listing.is_stopped(&ManagedHost::ssh(host("web-01", None))));
        assert_eq!(listing.host_state(lab).as_deref(), Some("Stopped"));
        assert_eq!(listing.host_state(ubuntu).as_deref(), Some("Kept running"));
        assert!(listing.is_pending("Ubuntu"));
        assert!(!listing.is_pending("Containerlab"));
        // A launcher that enters as another user starts the distribution, and is no row of it.
        assert_eq!(
            listing
                .distribution_started_by(&saved[1])
                .map(|distribution| distribution.name.as_str()),
            Some("Containerlab")
        );
        // Not listed automatically, only the saved profiles stand for one.
        let hidden = WslListing::new(&saved, false, &known, &IndexMap::new(), &BTreeSet::new());
        assert_eq!(hidden.hosts.len(), 1);
        assert!(hidden.automatic.is_empty());
    }

    #[test]
    fn a_row_offers_to_start_a_stopped_distribution_and_to_stop_one_that_runs() {
        let label = |running: Option<bool>, pending: bool| {
            wsl_run_label(&distribution("Ubuntu", running), pending)
        };
        assert_eq!(label(Some(true), false).as_deref(), Some("Stop Ubuntu"));
        assert_eq!(
            label(Some(false), false).as_deref(),
            Some("Start Ubuntu and keep it running")
        );
        assert_eq!(label(None, false), None);
        assert_eq!(label(Some(true), true).as_deref(), Some("Stopping Ubuntu"));
        assert_eq!(label(Some(false), true).as_deref(), Some("Starting Ubuntu"));
        assert_eq!(label(None, true).as_deref(), Some("Starting Ubuntu"));
        assert_eq!(
            wsl_stop_question("Ubuntu"),
            (
                "Stop \u{201c}Ubuntu\u{201d}?".to_string(),
                "Every terminal, program and container running in this WSL distribution ends. Its files are kept.",
                "Stop"
            )
        );
    }

    #[test]
    fn a_launcher_says_whether_its_distribution_runs_before_its_command_line() {
        let root = launcher("root", "Lab as root", &["-d", "Containerlab", "-u", "root"]);
        assert_eq!(
            launcher_tooltip(&root, Some(&distribution("Containerlab", Some(true)))),
            "Running \u{b7} wsl.exe -d Containerlab -u root"
        );
        assert_eq!(
            launcher_tooltip(&root, Some(&distribution("Containerlab", None))),
            "wsl.exe -d Containerlab -u root"
        );
        assert_eq!(
            launcher_tooltip(&shell_launcher("auto", "Shell", &["-l"], ""), None),
            "Automatic shell -l"
        );
    }

    // --- tests/unit/client/wsl-host-list.test.ts -------------------------------------------

    #[test]
    fn a_distribution_is_a_host_with_the_key_its_sessions_are_kept_under() {
        let hosts = distributions(&[]);
        let [lab, ubuntu] = &hosts[..] else {
            panic!("two distributions");
        };
        assert_eq!(managed_host_key(lab), "wsl:containerlab");
        assert_eq!(managed_host_display_name(ubuntu), "Ubuntu");
        assert!(lab.wsl_entry().is_some_and(|entry| entry.automatic));
        assert!(!hosts.iter().any(ManagedHost::is_saved));
        // No record of it is kept: the server has no name for it.
        assert_eq!(managed_host_ref(lab), None);
        assert_eq!(managed_host_address(lab), "WSL \u{b7} Containerlab");
        assert!(!managed_host_supports_sftp(lab));
        let copy = managed_host_copy_command(lab, &[]);
        assert_eq!(
            (copy.label, copy.text.as_str()),
            ("Copy wsl command", "wsl.exe -d Containerlab")
        );
    }

    #[test]
    fn a_distribution_is_the_saved_profile_that_stands_for_it_where_one_does() {
        let saved = launcher("mine", "Lab", &["-d", "Containerlab"]);
        let ubuntu = automatic().remove(1);
        let launchers = [saved, ubuntu.clone()];
        let hosts = wsl_managed_hosts(
            &launchers,
            &wsl_launcher_hosts(&launchers, &installed()),
            &IndexMap::new(),
            &[ubuntu],
        );
        let lab = &hosts[0];
        assert_eq!(managed_host_display_name(lab), "Lab");
        assert!(lab.wsl_entry().is_some_and(|entry| !entry.automatic));
        assert_eq!(managed_host_key(lab), "wsl:containerlab");
    }

    #[test]
    fn a_distribution_is_filed_in_the_folder_it_was_put_in() {
        let hosts = distributions(&[("wsl:containerlab", placed(Some("Labs/Local"), None))]);
        assert_eq!(hosts[0].group(), Some("Labs/Local"));
        assert_eq!(hosts[1].group(), None);
    }

    #[test]
    fn a_distribution_is_found_by_a_search_for_its_name_or_for_wsl() {
        let find = |needle: &str| -> Vec<String> {
            group_listed_hosts(
                &[host("web-01", None)],
                &[],
                &[ROOT.into()],
                Some(ROOT),
                needle,
                &distributions(&[]),
            )
            .iter()
            .flat_map(|group| group.hosts.iter())
            .map(|host| managed_host_display_name(host).to_string())
            .collect()
        };
        assert_eq!(find("ubun"), ["Ubuntu"]);
        assert_eq!(find("wsl"), ["Containerlab", "Ubuntu"]);
        assert_eq!(find("web"), ["web-01"]);
        let hosts = distributions(&[]);
        assert!(best_managed_host_match(&hosts, "contain").is_some_and(|found| !found.is_saved()));
    }

    #[test]
    fn lists_the_hosts_that_are_in_no_folder_directly_after_the_folders() {
        let built = tree(
            &[
                host("web-01", Some("Production")),
                host("loose", None),
                ssh("lab-01", None, None, OTHER),
            ],
            &distributions(&[
                ("wsl:containerlab", placed(None, Some(0.5))),
                ("wsl:ubuntu", placed(None, Some(1.5))),
            ]),
        );
        assert_eq!(
            rows(&built),
            [
                "[Production]",
                "  web-01",
                "Containerlab",
                "Ubuntu",
                "lab-01",
                "loose"
            ]
        );
        // One run, whichever ssh_config file a host comes from, with no row of its own.
        assert_eq!(root_keys(&built), ["folder:production", UNFILED_KEY]);
        assert_eq!(built.hosts.len(), 5);
    }

    #[test]
    fn lists_a_distribution_nobody_has_placed_yet_first_above_the_folders() {
        let hosts = [host("web-01", Some("Production")), host("loose", None)];
        let found = tree(&hosts, &distributions(&[]));
        assert_eq!(
            rows(&found),
            [
                "Containerlab",
                "Ubuntu",
                "[Production]",
                "  web-01",
                "loose"
            ]
        );
        assert_eq!(
            root_keys(&found),
            [UNPLACED_KEY, "folder:production", UNFILED_KEY]
        );
        // Once it was given a place among the hosts, or a folder, it is listed there.
        let placed_tree = tree(
            &hosts,
            &distributions(&[
                ("wsl:containerlab", placed(None, Some(0.5))),
                ("wsl:ubuntu", placed(Some("Production"), None)),
            ]),
        );
        assert_eq!(
            rows(&placed_tree),
            [
                "[Production]",
                "  Ubuntu",
                "  web-01",
                "Containerlab",
                "loose"
            ]
        );
        assert_eq!(root_keys(&placed_tree), ["folder:production", UNFILED_KEY]);
    }

    #[test]
    fn keeps_a_heading_for_nothing_but_a_folder_somebody_made() {
        let built = tree(&[host("loose", None)], &distributions(&[]));
        let unfolded = flatten_visible_tree(&built, &|_| true, &|_| None);
        assert!(unfolded.iter().all(|row| row.node.is_host()));
        let folded = flatten_visible_tree(&built, &|_| false, &|_| None);
        assert_eq!(
            folded
                .iter()
                .map(|row| row.key.as_str())
                .collect::<Vec<_>>(),
            ["wsl:containerlab", "wsl:ubuntu", "ssh:loose"]
        );
    }

    #[test]
    fn lists_a_distribution_inside_the_folder_it_is_filed_in() {
        let built = tree(
            &[host("web-01", Some("Labs"))],
            &distributions(&[("wsl:ubuntu", placed(Some("Labs"), None))]),
        );
        assert_eq!(
            rows(&built),
            ["Containerlab", "[Labs]", "  Ubuntu", "  web-01"]
        );
    }

    #[test]
    fn makes_a_folder_of_one_that_only_a_distribution_is_in() {
        let built = tree(
            &[],
            &distributions(&[("wsl:ubuntu", placed(Some("Local/Linux"), None))]),
        );
        assert_eq!(
            rows(&built),
            ["Containerlab", "[Local]", "  [Linux]", "    Ubuntu"]
        );
    }

    #[test]
    fn puts_the_hosts_where_they_were_dragged_to_a_distribution_between_saved_ones() {
        let built = tree(
            &[ssh("a", None, Some(0), ROOT), ssh("b", None, Some(1), ROOT)],
            &distributions(&[
                ("wsl:ubuntu", placed(None, Some(0.5))),
                ("wsl:containerlab", placed(None, Some(-0.5))),
            ]),
        );
        assert_eq!(rows(&built), ["Containerlab", "a", "Ubuntu", "b"]);
    }

    #[test]
    fn has_no_heading_in_the_flat_list_by_name_nor_above_the_hosts_of_a_scope() {
        let built = tree(
            &[host("web-01", Some("Production")), host("loose", None)],
            &distributions(&[]),
        );
        let list = build_host_list_tree(
            &built,
            &HostListOptions {
                grouping: SidebarHostGrouping::Name,
                live_keys: &HashSet::new(),
                now: 0,
            },
        );
        assert_eq!(rows(&list), ["Containerlab", "loose", "Ubuntu", "web-01"]);
        let scope = build_host_scope_tree(&built, "");
        // A scope lists its folders to step into, folded, and every host below it after them.
        assert_eq!(
            rows_of(&scope.tree, false),
            ["[Production]", "Containerlab", "loose", "Ubuntu", "web-01"]
        );
    }

    #[test]
    fn names_the_kinds_of_hosts_when_the_list_is_grouped_by_kind() {
        let built = tree(&[host("loose", None)], &distributions(&[]));
        let list = build_host_list_tree(
            &built,
            &HostListOptions {
                grouping: SidebarHostGrouping::Kind,
                live_keys: &HashSet::new(),
                now: 0,
            },
        );
        assert_eq!(
            rows(&list),
            ["[SSH]", "  loose", "[WSL]", "  Containerlab", "  Ubuntu"]
        );
    }

    fn dragged(host_key: &str, parent_key: &str) -> DragSource {
        DragSource::Host {
            hosts: vec![DraggedHost {
                host_key: host_key.into(),
                parent_key: parent_key.into(),
            }],
        }
    }

    #[test]
    fn lets_a_host_leave_its_folder_by_being_dropped_beside_one_that_is_in_none() {
        let built = tree(
            &[host("web-01", Some("Production")), host("loose", None)],
            &distributions(&[]),
        );
        let beside = DropTarget::HostEdge {
            host_key: "ssh:loose".into(),
            parent_key: UNFILED_KEY.into(),
            edge: DropEdge::After,
        };
        assert_eq!(target_path(&beside, &built).as_deref(), Some(""));
        assert!(can_drop(
            &dragged("ssh:web-01", "folder:production"),
            &beside,
            &built
        ));
        // A distribution goes into a folder like any host, and among the hosts that are in
        // none.
        let fresh = dragged("wsl:ubuntu", UNPLACED_KEY);
        let into = DropTarget::IntoFolder {
            folder_key: "folder:production".into(),
        };
        assert!(can_drop(&fresh, &into, &built));
        assert!(can_drop(&fresh, &beside, &built));
        // Those not placed yet have no order to drop anything into.
        let among_fresh = DropTarget::HostEdge {
            host_key: "wsl:containerlab".into(),
            parent_key: UNPLACED_KEY.into(),
            edge: DropEdge::Before,
        };
        assert!(!can_drop(&fresh, &among_fresh, &built));
        assert!(!can_drop(
            &dragged("ssh:loose", UNFILED_KEY),
            &among_fresh,
            &built
        ));
    }

    #[test]
    fn plans_a_move_a_folder_rename_and_a_folder_removal_for_a_distribution_as_for_a_saved_host() {
        let hosts = distributions(&[("wsl:ubuntu", placed(Some("Labs/Local"), None))]);
        let names = |plan: Vec<FolderMove>| -> Vec<(String, Option<String>)> {
            plan.into_iter()
                .map(|item| (managed_host_key(&item.host), item.group))
                .collect()
        };
        let moved = |key: &str, group: &str| (key.to_string(), Some(group.to_string()));
        assert_eq!(
            names(move_hosts_plan(&hosts, "Labs")),
            [
                moved("wsl:containerlab", "Labs"),
                moved("wsl:ubuntu", "Labs")
            ]
        );
        assert_eq!(
            names(folder_rewrite_plan(&hosts, "Labs", "Lab")),
            [moved("wsl:ubuntu", "Lab/Local")]
        );
        assert_eq!(
            names(delete_folder_plan(&hosts, "Labs/Local")),
            [moved("wsl:ubuntu", "Labs")]
        );
        assert_eq!(
            names(delete_folder_plan(&hosts, "Labs")),
            [moved("wsl:ubuntu", "Local")]
        );
        // Nothing of such a move is sent: it is a change of the preferences.
        assert_eq!(
            wsl_folder_changes(&move_hosts_plan(&hosts, "")),
            [(
                "wsl:ubuntu".to_string(),
                WslHostPlacementChange {
                    group: Some(None),
                    sort_order: None
                }
            )]
        );
    }

    #[test]
    fn keeps_the_folder_and_the_place_of_a_distribution_with_the_preferences() {
        let group = |group: Option<&str>| WslHostPlacementChange {
            group: Some(group.map(Into::into)),
            sort_order: None,
        };
        let order = |sort_order: f64| WslHostPlacementChange {
            group: None,
            sort_order: Some(sort_order),
        };
        let mut stored = IndexMap::new();
        assert!(!place_wsl_hosts(&mut stored, &[]));
        assert!(place_wsl_hosts(
            &mut stored,
            &[("wsl:ubuntu".into(), group(Some("Labs")))]
        ));
        place_wsl_hosts(
            &mut stored,
            &[
                ("wsl:ubuntu".into(), order(1.5)),
                ("wsl:containerlab".into(), order(0.5)),
            ],
        );
        assert_eq!(
            stored,
            placement(&[
                ("wsl:ubuntu", placed(Some("Labs"), Some(1.5))),
                ("wsl:containerlab", placed(None, Some(0.5))),
            ])
        );
        // Out of every folder again: only its place is left.
        place_wsl_hosts(&mut stored, &[("wsl:ubuntu".into(), group(None))]);
        assert_eq!(stored["wsl:ubuntu"], placed(None, Some(1.5)));
        let automatic = automatic();
        let hosts = wsl_managed_hosts(
            &automatic,
            &wsl_launcher_hosts(&automatic, &installed()),
            &stored,
            &automatic,
        );
        assert_eq!(hosts[1].group(), None);
        // With neither left there is nothing to keep of it.
        let mut filed = placement(&[("wsl:ubuntu", placed(Some("Labs"), None))]);
        place_wsl_hosts(&mut filed, &[("wsl:ubuntu".into(), group(None))]);
        assert!(filed.is_empty());
    }

    #[test]
    fn numbers_distributions_between_the_saved_hosts_around_them() {
        let order = |keys: &[&str]| -> HashMap<String, f64> {
            let order: Vec<(String, bool)> = keys
                .iter()
                .map(|key| (key.to_string(), key.starts_with("wsl:")))
                .collect();
            wsl_sort_orders(&order).into_iter().collect()
        };
        let one = |key: &str, at: f64| HashMap::from([(key.to_string(), at)]);
        // The saved hosts are numbered 0, 1, 2 by the server, in the order sent.
        assert_eq!(
            order(&["ssh:a", "wsl:u", "ssh:b", "ssh:c"]),
            one("wsl:u", 0.5)
        );
        assert_eq!(order(&["wsl:u", "ssh:a"]), one("wsl:u", -0.5));
        assert_eq!(order(&["ssh:a", "wsl:u"]), one("wsl:u", 0.5));
        let two = order(&["ssh:a", "wsl:u", "wsl:c", "ssh:b"]);
        assert!(two["wsl:u"] > 0.0);
        assert!(two["wsl:c"] > two["wsl:u"]);
        assert!(two["wsl:c"] < 1.0);
        let alone = order(&["wsl:u", "wsl:c"]);
        assert!(alone["wsl:u"] < alone["wsl:c"]);
        // What a drag among saved hosts writes for the distributions it passed.
        let hosts = [
            ManagedHost::ssh(host("a", None)),
            distributions(&[]).remove(1),
            ManagedHost::ssh(host("b", None)),
        ];
        assert_eq!(
            wsl_order_changes(&hosts),
            [(
                "wsl:ubuntu".to_string(),
                WslHostPlacementChange {
                    group: None,
                    sort_order: Some(0.5)
                }
            )]
        );
    }

    #[test]
    fn offers_the_folders_only_the_preferences_know_of() {
        let empty = ["Spare".to_string()];
        assert_eq!(preference_folders(&empty, &IndexMap::new()), ["Spare"]);
        assert_eq!(
            preference_folders(
                &empty,
                &placement(&[
                    ("wsl:ubuntu", placed(Some("Labs/Local"), None)),
                    ("wsl:containerlab", placed(None, Some(0.5))),
                ])
            ),
            ["Spare", "Labs/Local"]
        );
    }

    #[test]
    fn shows_the_hosts_that_are_in_no_folder_as_one_section_without_a_heading_which_takes_drops() {
        let built = tree(
            &[host("web-01", Some("Production")), host("loose", None)],
            &distributions(&[]),
        );
        let sections = host_sections(&built);
        assert_eq!(
            sections
                .iter()
                .map(|section| (section.label.as_str(), section.headless))
                .collect::<Vec<_>>(),
            [("WSL", true), ("Production", false), ("Hosts", true)]
        );
        let (unplaced, unfiled) = (&sections[0], &sections[2]);
        assert_eq!(
            unplaced
                .hosts
                .iter()
                .map(managed_host_key)
                .collect::<Vec<_>>(),
            ["wsl:containerlab", "wsl:ubuntu"]
        );
        // Nothing is dropped among those not placed yet; one of them is placed by being
        // dropped elsewhere.
        let fresh = dragged("wsl:ubuntu", &unplaced.key);
        assert!(!can_drop_on_section(&fresh, unplaced));
        assert!(can_drop_on_section(&fresh, unfiled));
        assert_eq!(
            unfiled
                .hosts
                .iter()
                .map(managed_host_key)
                .collect::<Vec<_>>(),
            ["ssh:loose"]
        );
        assert!(can_drop_on_section(
            &dragged("ssh:web-01", "folder:production"),
            unfiled
        ));
        assert_eq!(unfiled.path.as_deref(), Some(""));
    }

    #[test]
    fn a_tab_learns_its_distribution_and_where_its_shell_starts() {
        let local = |shell: &str, args: &[&str], environment: Option<serde_json::Value>| {
            SessionProfile::Local(crate::model::LocalProfile {
                shell: Some(shell.into()),
                args: Some(args.iter().map(|arg| (*arg).to_owned()).collect()),
                environment: environment
                    .map(|target| serde_json::from_value(target).expect("a target")),
                ..Default::default()
            })
        };
        let said = WslSessionInfo {
            distribution: "Ubuntu".into(),
            home: "/home/me".into(),
            cwd: "/home/me/work".into(),
        };
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        let plain = tabs.open(local("wsl.exe", &[], None), "WSL");
        assert!(wsl_session_ready(&mut tabs, &plain, &said));
        let tab = tabs.tab(&plain).expect("the tab");
        assert_eq!(
            tab.wsl,
            Some(WslHome {
                distribution: "Ubuntu".into(),
                home: "/home/me".into(),
            })
        );
        assert_eq!(
            tab.terminal_cwd.as_deref(),
            Some(r"\\wsl.localhost\Ubuntu\home\me\work")
        );
        // What its shell reports from then on is kept by the Windows path too; the folders
        // of Windows it is in already have one.
        assert_eq!(
            followed_cwd(tab, "/home/me/src"),
            r"\\wsl.localhost\Ubuntu\home\me\src"
        );
        assert_eq!(followed_cwd(tab, "/mnt/c/Users/me"), r"C:\Users\me");
        assert_eq!(followed_cwd(tab, r"C:\Users\me"), r"C:\Users\me");
        // The same news again changes nothing, and a folder the shell reported stays.
        assert!(!wsl_session_ready(&mut tabs, &plain, &said));
        tabs.update(
            &plain,
            TabPatch {
                terminal_cwd: Some(Some(r"\\wsl.localhost\Ubuntu\srv".into())),
                ..Default::default()
            },
        );
        wsl_session_ready(&mut tabs, &plain, &said);
        assert_eq!(
            tabs.tab(&plain).and_then(|tab| tab.terminal_cwd.as_deref()),
            Some(r"\\wsl.localhost\Ubuntu\srv")
        );

        // A terminal a server keeps is wherever it was left, which its server tells.
        let kept = tabs.open(
            local(
                "wsl.exe",
                &["-d", "Ubuntu"],
                Some(serde_json::json!({"kind": "tmux", "session": "main"})),
            ),
            "main",
        );
        assert!(wsl_session_ready(&mut tabs, &kept, &said));
        let tab = tabs.tab(&kept).expect("the tab");
        assert!(tab.wsl.is_some());
        assert_eq!(tab.terminal_cwd, None);

        // A shell of this computer reports its folders as they are.
        let cmd = tabs.open(local("cmd.exe", &[], None), "cmd");
        let tab = tabs.tab(&cmd).expect("the tab");
        assert_eq!(followed_cwd(tab, "/home/me"), "/home/me");
        assert!(!wsl_session_ready(&mut tabs, "gone", &said));
    }

    #[test]
    fn a_folder_its_server_tells_is_followed_as_one_its_shell_reports() {
        let local = |shell: &str, args: &[&str], environment: Option<serde_json::Value>| {
            SessionProfile::Local(crate::model::LocalProfile {
                shell: Some(shell.into()),
                args: Some(args.iter().map(|arg| (*arg).to_owned()).collect()),
                environment: environment
                    .map(|target| serde_json::from_value(target).expect("a target")),
                ..Default::default()
            })
        };
        let cwd = |tabs: &TabsState, id: &str| {
            tabs.tab(id)
                .and_then(|tab| tab.terminal_cwd.clone())
                .unwrap_or_default()
        };
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        // A tmux session in a distribution: the tab is nowhere until tmux tells where its
        // pane is, and keeps that by the Windows path, as every file of this computer.
        let kept = tabs.open(
            local(
                "wsl.exe",
                &["-d", "Ubuntu"],
                Some(serde_json::json!({"kind": "tmux", "session": "main"})),
            ),
            "main",
        );
        let said = WslSessionInfo {
            distribution: "Ubuntu".into(),
            home: "/home/me".into(),
            cwd: "/home/me".into(),
        };
        wsl_session_ready(&mut tabs, &kept, &said);
        assert_eq!(cwd(&tabs, &kept), "");
        assert!(follow_server_cwd(&mut tabs, &kept, "/home/me/work"));
        assert_eq!(cwd(&tabs, &kept), r"\\wsl.localhost\Ubuntu\home\me\work");
        // The same folder again is no news.
        assert!(!follow_server_cwd(&mut tabs, &kept, "/home/me/work"));
        // A folder of Windows has its path already.
        assert!(follow_server_cwd(&mut tabs, &kept, "/mnt/c/Users/me"));
        assert_eq!(cwd(&tabs, &kept), r"C:\Users\me");
        assert!(!follow_server_cwd(&mut tabs, &kept, "/mnt/c/Users/me"));
        // Only an absolute path is a folder to follow.
        for told in ["", "work", "~/work", r"C:\Users\me\work"] {
            assert!(!follow_server_cwd(&mut tabs, &kept, told), "{told}");
        }
        assert_eq!(cwd(&tabs, &kept), r"C:\Users\me");

        // On a host that is no distribution the folder is kept as it is told.
        let remote = tabs.open(crate::model::ssh_profile("build-01"), "build-01");
        assert!(follow_server_cwd(&mut tabs, &remote, "/srv/app"));
        assert_eq!(cwd(&tabs, &remote), "/srv/app");
        assert!(!follow_server_cwd(&mut tabs, &remote, "/srv/app"));
        assert!(follow_server_cwd(&mut tabs, &remote, "/srv"));
        assert_eq!(cwd(&tabs, &remote), "/srv");
        // A tab that is gone follows nothing.
        assert!(!follow_server_cwd(&mut tabs, "gone", "/srv"));
    }

    #[test]
    fn opening_a_distribution_from_the_host_list_opens_its_login_shell() {
        let lab = distributions(&[]).remove(0);
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        let mut guard = LaunchGuard::default();
        connect_managed_host(&mut tabs, &mut guard, &lab, None, Instant::now());
        let tab = &tabs.tabs[0];
        match &tab.profile {
            Some(SessionProfile::Local(profile)) => {
                assert_eq!(profile.shell.as_deref(), Some("wsl.exe"));
                assert_eq!(
                    profile.args.as_deref(),
                    Some(&["-d".to_string(), "Containerlab".to_string()][..])
                );
            }
            other => panic!("not a local shell: {other:?}"),
        }
        assert_eq!(tab.title, "Containerlab");
        // In a set of hosts started together it is the same shell.
        let entry = session_set_entry(&lab).expect("a session");
        assert_eq!(Some(&entry.profile), tab.profile.as_ref());
        assert_eq!(entry.title, "Containerlab");
    }
}
