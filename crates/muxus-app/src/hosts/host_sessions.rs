//! Which tabs of the window belong to a sidebar host.
//! Port of `client/src/host-sessions.ts` at v0.18.0.
//!
//! An older copy of `tab_host_key` lives in `features::launcher::sessions` and
//! `sidebar::live_counts`; this one knows the WSL distributions too.

use muxus_core::wsl::wsl_launch;

use crate::model::SessionProfile;
use crate::state::tabs::{PaneTool, TerminalTab};

// WSL distributions as hosts (`client/src/wsl-hosts.ts`). The three helpers the tabs need
// are kept here until the package that lists the distributions brings the rest.

const WSL_HOST_PREFIX: &str = "wsl:";

/// The key a distribution's sessions and workloads are kept under. WSL takes its names in
/// any case (`wslHostKey`).
pub(super) fn wsl_host_key(distribution: &str) -> String {
    format!("{WSL_HOST_PREFIX}{}", distribution.to_lowercase())
}

/// `isWslHostKey`.
pub(super) fn is_wsl_host_key(key: &str) -> bool {
    key.starts_with(WSL_HOST_PREFIX)
}

/// The distribution a local tab is in: the one its launch names, or for plain `wsl.exe`
/// the default one, which the server names once the tab is open (`tabWslDistribution`).
pub(super) fn tab_wsl_distribution(tab: &TerminalTab) -> Option<String> {
    let Some(SessionProfile::Local(profile)) = &tab.profile else {
        return None;
    };
    let args: &[String] = profile.args.as_deref().unwrap_or_default();
    let launch = wsl_launch(profile.shell.as_deref(), args)?;
    launch
        .distribution
        .or_else(|| tab.wsl.as_ref().map(|wsl| wsl.distribution.clone()))
}

/// The sidebar host a tab was opened from, keyed like `managed_host_key`. The shells of
/// this computer and ad-hoc remote sessions without a saved profile belong to no host.
pub fn tab_host_key(tab: &TerminalTab) -> Option<String> {
    let profile = tab.profile.as_ref()?;
    // A pane that still asks what to show is no session of its host yet.
    if tab.tool == Some(PaneTool::New) {
        return None;
    }
    if let SessionProfile::Local(_) = profile {
        return tab_wsl_distribution(tab)
            .filter(|distribution| !distribution.is_empty())
            .map(|distribution| wsl_host_key(&distribution));
    }
    if let Some(id) = profile.profile_id().filter(|id| !id.is_empty()) {
        return Some(format!("profile:{id}"));
    }
    match profile {
        SessionProfile::Ssh(ssh) => Some(format!("ssh:{}", ssh.target)),
        _ => None,
    }
}

/// Every tab opened from one sidebar host, of the tabs in the window-wide order the tab
/// numbers follow: live, connecting and ended alike, since an ended tab is still somewhere
/// to jump back to.
pub fn host_session_tabs<'a>(
    ordered: impl IntoIterator<Item = &'a TerminalTab>,
    host_key: &str,
) -> Vec<&'a TerminalTab> {
    ordered
        .into_iter()
        .filter(|tab| tab_host_key(tab).as_deref() == Some(host_key))
        .collect()
}

/// The tabs that opening the host leads to: its sessions, but not a file browser or another
/// tool beside them.
pub fn tabs_to_open<'a>(
    ordered: impl IntoIterator<Item = &'a TerminalTab>,
    host_key: &str,
) -> Vec<&'a TerminalTab> {
    host_session_tabs(ordered, host_key)
        .into_iter()
        .filter(|tab| tab.tool.is_none())
        .collect()
}

#[cfg(test)]
mod tests {
    use muxus_core::protocol::{LocalProfile, SerialProfile, SshProfile, TelnetProfile};

    use super::*;
    use crate::hosts::managed::{ManagedHost, managed_host_key};
    use crate::hosts::test_support::ssh_host;
    use crate::state::tab_state::WslHome;
    use crate::state::tabs::{IdGen, TabPatch, TabStatus, TabsState, tabs_in_order};
    use crate::state::workspace_layout::PaneDirection;

    // tests/unit/client/host-sessions.test.ts

    fn tab(profile: Option<SessionProfile>) -> TerminalTab {
        TerminalTab::fresh("t", "pane", "t", profile)
    }

    fn ssh(target: &str, profile_id: Option<&str>) -> SessionProfile {
        let mut profile = SshProfile::new(target);
        profile.profile_id = profile_id.map(Into::into);
        SessionProfile::Ssh(profile)
    }

    fn shell(shell: &str, args: &[&str]) -> SessionProfile {
        SessionProfile::Local(LocalProfile {
            shell: Some(shell.into()),
            args: Some(args.iter().map(|arg| (*arg).to_owned()).collect()),
            ..LocalProfile::default()
        })
    }

    #[test]
    fn keys_tabs_the_way_the_sidebar_keys_the_hosts_they_came_from() {
        assert_eq!(
            tab_host_key(&tab(Some(ssh("web", None)))),
            Some(managed_host_key(&ManagedHost::ssh(ssh_host("web", None))))
        );
        assert_eq!(
            tab_host_key(&tab(Some(ssh("db", Some("p1"))))).as_deref(),
            Some("profile:p1")
        );
        let mut serial = SerialProfile::new("/dev/ttyUSB0");
        serial.profile_id = Some("p1".into());
        assert_eq!(
            tab_host_key(&tab(Some(SessionProfile::Serial(serial)))).as_deref(),
            Some("profile:p1")
        );
    }

    #[test]
    fn keys_a_shell_in_a_wsl_distribution_by_the_distribution_whatever_its_name_is_written_like() {
        // The row of the distribution "Ubuntu" has the key of `wslHostKey('Ubuntu')`.
        assert_eq!(wsl_host_key("Ubuntu"), "wsl:ubuntu");
        assert_eq!(
            tab_host_key(&tab(Some(shell("wsl.exe", &["-d", "ubuntu"])))).as_deref(),
            Some("wsl:ubuntu")
        );
    }

    #[test]
    fn leaves_local_shells_blank_tabs_and_unsaved_non_ssh_sessions_without_a_host() {
        assert_eq!(
            tab_host_key(&tab(Some(SessionProfile::Local(LocalProfile::default())))),
            None
        );
        assert_eq!(tab_host_key(&tab(None)), None);
        assert_eq!(
            tab_host_key(&tab(Some(SessionProfile::Telnet(TelnetProfile {
                profile_id: None,
                host: "sw1".into(),
                port: 23,
            })))),
            None
        );
    }

    #[test]
    fn lists_every_tab_of_one_host_in_window_order_ended_ones_included() {
        let mut tabs = TabsState::with_pane("pane-test", IdGen::sequential());
        let first = tabs.open(ssh("web", None), "web");
        tabs.open(ssh("db", None), "db");
        tabs.open(SessionProfile::Local(LocalProfile::default()), "Local");
        assert!(tabs.split("pane-test", PaneDirection::Right).is_some());
        let second = tabs.open(ssh("web", None), "web (2)");
        tabs.update(
            &first,
            TabPatch {
                status: Some(TabStatus::Closed),
                ..Default::default()
            },
        );
        let ids: Vec<&str> = host_session_tabs(tabs_in_order(&tabs.root, &tabs.tabs), "ssh:web")
            .into_iter()
            .map(|tab| tab.id.as_str())
            .collect();
        assert_eq!(ids, [first.as_str(), second.as_str()]);
        assert!(host_session_tabs(tabs_in_order(&tabs.root, &tabs.tabs), "ssh:nowhere").is_empty());
    }

    // Not in the TypeScript tests.

    #[test]
    fn a_pane_that_still_asks_what_to_show_is_no_session_of_its_host() {
        let mut asking = tab(Some(ssh("web", None)));
        asking.tool = Some(PaneTool::New);
        assert_eq!(tab_host_key(&asking), None);
    }

    #[test]
    fn opening_a_host_leads_to_its_sessions_not_to_the_tools_beside_them() {
        let session = TerminalTab::fresh("a", "pane", "web", Some(ssh("web", None)));
        let mut files = TerminalTab::fresh("b", "pane", "web", Some(ssh("web", None)));
        files.tool = Some(PaneTool::Files);
        let other = TerminalTab::fresh("c", "pane", "db", Some(ssh("db", None)));
        let tabs = [session, files, other];
        let ids = |listed: Vec<&TerminalTab>| -> Vec<String> {
            listed.into_iter().map(|tab| tab.id.clone()).collect()
        };
        assert_eq!(ids(host_session_tabs(&tabs, "ssh:web")), ["a", "b"]);
        assert_eq!(ids(tabs_to_open(&tabs, "ssh:web")), ["a"]);
    }

    // tests/unit/client/wsl-hosts.test.ts, the cases of the helpers kept here.

    #[test]
    fn a_distribution_has_a_key_of_its_own_whatever_case_its_name_is_written_in() {
        assert_eq!(wsl_host_key("Containerlab"), "wsl:containerlab");
        assert!(is_wsl_host_key(&wsl_host_key("Ubuntu")));
        assert!(!is_wsl_host_key("local"));
    }

    #[test]
    fn a_distribution_is_told_from_the_tab_by_the_launch_or_for_plain_wsl_by_what_the_server_said()
    {
        let named = tab(Some(shell("wsl.exe", &["-d", "Ubuntu"])));
        assert_eq!(tab_wsl_distribution(&named).as_deref(), Some("Ubuntu"));
        let mut default = tab(Some(shell("wsl.exe", &[])));
        assert_eq!(tab_wsl_distribution(&default), None);
        default.wsl = Some(WslHome {
            distribution: "Containerlab".into(),
            home: "/home/me".into(),
        });
        assert_eq!(
            tab_wsl_distribution(&default).as_deref(),
            Some("Containerlab")
        );
        assert_eq!(
            tab_wsl_distribution(&tab(Some(shell("pwsh.exe", &[])))),
            None
        );
        assert_eq!(tab_wsl_distribution(&tab(Some(ssh("box", None)))), None);
    }
}
