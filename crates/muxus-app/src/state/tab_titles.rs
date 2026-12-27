//! What a tab is called (`client/src/tab-titles.ts`).
//!
//! A tab's `title` is the name it has for good: the one Muxus gave it, or the one the person
//! gave it, in which case `auto_title` holds the name Muxus would give it meanwhile.
//! `program_title` is the name the far end gave a session that was opened by its address; it
//! is shown in place of the address and written down nowhere.

use muxus_core::api::{SshHostEntry, listed_host_for};

use super::tab_state::{TabPatch, TabStatus, TerminalTab};
use super::workspace_layout::PaneTool;
use crate::model::SessionProfile;

/// `toolNames`: what a pane that shows a tool is called.
pub fn tool_name(tool: PaneTool) -> &'static str {
    match tool {
        PaneTool::Files => "File browser",
        PaneTool::Ports => "Port forwarding",
        PaneTool::Git => "Source control",
        PaneTool::Workloads => "Workloads",
        PaneTool::Stats => "Host monitor",
        PaneTool::New => "New pane",
    }
}

/// What a tab is called on screen.
pub fn tab_title(tab: &TerminalTab) -> &str {
    if tab.auto_title.is_some() {
        return &tab.title;
    }
    if let Some(tool) = tab.tool {
        return tool_name(tool);
    }
    tab.program_title.as_deref().unwrap_or(&tab.title)
}

/// What a tab is called, and the address it was opened by where the far end named it.
pub fn tab_title_hint(tab: &TerminalTab) -> String {
    let shown = tab_title(tab);
    if shown == tab.title {
        shown.to_owned()
    } else {
        format!("{shown} · {}", tab.title)
    }
}

/// The folder a tab was last in, as the lists write it. A shell in WSL is in /home/me, whatever
/// Windows calls it.
pub fn tab_folder(tab: &TerminalTab) -> Option<String> {
    let cwd = tab.terminal_cwd.as_deref().filter(|cwd| !cwd.is_empty())?;
    Some(match &tab.wsl {
        Some(wsl) => muxus_term::drop_paths::wsl_path(cwd, Some(&wsl.distribution)),
        None => cwd.to_owned(),
    })
}

/// The folder a running terminal is in, where its shell reports it.
pub fn running_tab_folder(tab: &TerminalTab) -> Option<String> {
    (tab.status == TabStatus::Connected && tab.tool.is_none())
        .then(|| tab_folder(tab))
        .flatten()
}

/// What a tab is called and the folder it is in, which tells the terminals of one host apart.
pub fn tab_title_and_folder(tab: &TerminalTab) -> String {
    let title = tab_title_hint(tab);
    match running_tab_folder(tab) {
        Some(folder) if !title.contains(&folder) => format!("{title} · {folder}"),
        _ => title,
    }
}

/// The name Muxus gives a tab, whether or not the person gave it another.
pub fn automatic_title(tab: &TerminalTab) -> &str {
    tab.auto_title.as_deref().unwrap_or(&tab.title)
}

/// Give a tab a new name of Muxus's own; a name the person gave it stays.
pub fn automatic_title_patch(tab: &TerminalTab, title: impl Into<String>) -> TabPatch {
    if tab.auto_title.is_none() {
        TabPatch {
            title: Some(title.into()),
            ..TabPatch::default()
        }
    } else {
        TabPatch {
            auto_title: Some(Some(title.into())),
            ..TabPatch::default()
        }
    }
}

/// The person names a tab. An empty name takes theirs away again, and leaving the name on
/// screen as it was changes nothing.
pub fn rename_patch(tab: &TerminalTab, name: &str) -> Option<TabPatch> {
    let wanted = muxus_core::js::js_trim(name);
    if wanted.is_empty() {
        let automatic = tab.auto_title.clone()?;
        return Some(TabPatch {
            title: Some(automatic),
            auto_title: Some(None),
            ..TabPatch::default()
        });
    }
    if wanted == tab_title(tab) {
        return None;
    }
    Some(TabPatch {
        title: Some(wanted.to_owned()),
        auto_title: Some(Some(automatic_title(tab).to_owned())),
        ..TabPatch::default()
    })
}

const DEFAULT_TELNET_PORT: u16 = 23;

/// The title of a tab opened by its address, as links and quick connect name it. `None` for a
/// session that is neither SSH nor Telnet.
pub fn address_title(profile: &SessionProfile) -> Option<String> {
    match profile {
        SessionProfile::Ssh(ssh) => Some(ssh.target.clone()),
        SessionProfile::Telnet(telnet) => {
            let host = if telnet.host.contains(':') {
                format!("[{}]", telnet.host)
            } else {
                telnet.host.clone()
            };
            Some(if telnet.port == DEFAULT_TELNET_PORT {
                host
            } else {
                format!("{host}:{}", telnet.port)
            })
        }
        _ => None,
    }
}

/// Whether a tab takes a name from the far end: a Telnet or SSH session opened by its address,
/// which is all it is called. Saved hosts and aliases of the OpenSSH configuration have a name
/// already, and the server that keeps a Rex or tmux session tells what its terminals are
/// called. `ssh_hosts` is `None` while an alias cannot be told from an address yet.
pub fn takes_program_title(tab: &TerminalTab, ssh_hosts: Option<&[SshHostEntry]>) -> bool {
    let Some(profile) = &tab.profile else {
        return false;
    };
    let Some(address) = address_title(profile) else {
        return false;
    };
    if profile.profile_id().is_some_and(|id| !id.is_empty()) || automatic_title(tab) != address {
        return false;
    }
    match profile {
        SessionProfile::Telnet(_) => true,
        SessionProfile::Ssh(ssh) => {
            ssh.environment.is_none()
                && (ssh.use_config == Some(false)
                    || ssh_hosts.is_some_and(|hosts| listed_host_for(hosts, &ssh.target).is_none()))
        }
        _ => false,
    }
}
