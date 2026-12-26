//! What the tunnel editor holds and saves (`client/src/components/TunnelEditorDialog.tsx`):
//! the rule, the name, the two ways to say where the tunnel connects, and what keeps a
//! half-typed key file or jump host from being left behind.

use muxus_core::api::{ConfigForward, SshHostEntry, TunnelInput, TunnelRecord, TunnelSshOptions};
use muxus_core::js::{is_js_whitespace, js_trim};

use super::rule::{ForwardDraft, forward_draft, port_ok, to_port};
use crate::features::host_editor::logic::draft::{
    AuthMode, HostDraft, RouteMode, Storage, blank_draft,
};

/// `TunnelEditorState`: what the dialog opens on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TunnelEditorState {
    /// Present when editing an existing tunnel.
    pub tunnel: Option<TunnelRecord>,
    /// Preselected SSH target for new tunnels.
    pub prefill_target: Option<String>,
}

/// `ConnectionMode`: where the tunnel's SSH connection comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionMode {
    /// A host of the SSH configuration, or an address typed in its place.
    Host,
    /// Connection settings kept with the tunnel.
    Custom,
}

/// `TunnelDraft`: what the tunnel editor holds, for telling whether closing it loses
/// something.
#[derive(Debug, Clone, PartialEq)]
pub struct TunnelDraft {
    pub rule: ForwardDraft,
    pub name: String,
    pub mode: ConnectionMode,
    pub host_target: String,
    pub custom: HostDraft,
    /// A key file typed but not added (`custom.pendingKey`).
    pub pending_key: String,
    /// A jump host typed but not added (`custom.pendingJump`).
    pub pending_jump: String,
    pub auto_start: bool,
    pub auto_reconnect: bool,
}

impl TunnelDraft {
    /// The fields the editor opens with.
    pub fn new(state: &TunnelEditorState) -> Self {
        let editing = state.tunnel.as_ref();
        let config_backed = editing.is_none_or(|tunnel| tunnel.ssh_options.is_none());
        Self {
            rule: forward_draft(editing.map(rule_of).as_ref()),
            name: editing
                .and_then(|tunnel| tunnel.name.clone())
                .unwrap_or_default(),
            mode: if config_backed {
                ConnectionMode::Host
            } else {
                ConnectionMode::Custom
            },
            host_target: if config_backed {
                editing
                    .map(|tunnel| tunnel.target.clone())
                    .or_else(|| state.prefill_target.clone())
                    .unwrap_or_default()
            } else {
                String::new()
            },
            custom: custom_draft(editing, state.prefill_target.as_deref()),
            pending_key: String::new(),
            pending_jump: String::new(),
            auto_start: editing.is_some_and(|tunnel| tunnel.auto_start),
            auto_reconnect: editing.is_some_and(|tunnel| tunnel.auto_reconnect),
        }
    }

    /// The SSH server the form's diagram names (`server`): empty until one is typed.
    pub fn server(&self) -> &str {
        js_trim(match self.mode {
            ConnectionMode::Host => &self.host_target,
            ConnectionMode::Custom => &self.custom.alias_text,
        })
    }

    /// `tunnelKeyProblem(custom)`.
    pub fn key_problem(&self) -> Option<&'static str> {
        tunnel_key_problem(&self.custom, &self.pending_key)
    }

    /// `tunnelJumpProblem(custom)`.
    pub fn jump_problem(&self) -> Option<&'static str> {
        tunnel_jump_problem(&self.custom, &self.pending_jump)
    }

    /// `invalidHostname`: a custom hostname with a space in it.
    pub fn invalid_hostname(&self) -> bool {
        js_trim(&self.custom.alias_text)
            .chars()
            .any(is_js_whitespace)
    }

    /// `connectionOk`. `host_needs_system_openssh`: the chosen host connects with the
    /// computer's `ssh`, which a tunnel cannot use.
    pub fn connection_ok(&self, host_needs_system_openssh: bool) -> bool {
        match self.mode {
            ConnectionMode::Host => {
                !js_trim(&self.host_target).is_empty() && !host_needs_system_openssh
            }
            ConnectionMode::Custom => {
                !js_trim(&self.custom.alias_text).is_empty()
                    && !self.invalid_hostname()
                    && (self.custom.port.is_empty() || port_ok(&self.custom.port))
                    && self.key_problem().is_none()
                    && self.jump_problem().is_none()
            }
        }
    }

    /// What Save sends: the tunnel `id` when editing, and the rule the form spells.
    pub fn input(&self, id: Option<&str>, forward: &ConfigForward) -> TunnelInput {
        let name = js_trim(&self.name);
        TunnelInput {
            id: id.map(str::to_owned),
            name: (!name.is_empty()).then(|| name.to_owned()),
            target: self.server().to_owned(),
            ssh_options: (self.mode == ConnectionMode::Custom)
                .then(|| custom_ssh_options(&self.custom)),
            kind: forward.kind,
            bind_port: forward.bind_port,
            target_host: forward.target_host.clone(),
            target_port: forward.target_port,
            auto_start: Some(self.auto_start),
            auto_reconnect: Some(self.auto_reconnect),
        }
    }
}

/// A saved tunnel's rule.
fn rule_of(tunnel: &TunnelRecord) -> ConfigForward {
    ConfigForward {
        kind: tunnel.kind,
        bind_port: tunnel.bind_port,
        target_host: tunnel.target_host.clone(),
        target_port: tunnel.target_port,
    }
}

/// What of a host draft counts when two are compared (`hostDraftChanged`): every choice
/// of a sign-in sets `identitiesOnly`, but it says something only about key files.
fn comparable(host: &HostDraft) -> HostDraft {
    HostDraft {
        identities_only: if host.auth_mode == AuthMode::Key {
            host.identities_only
        } else {
            None
        },
        ..host.clone()
    }
}

/// `tunnelDraftChanged`: of the two connections, only the one that is chosen counts.
pub fn tunnel_draft_changed(draft: &TunnelDraft, opened: &TunnelDraft) -> bool {
    if draft.rule != opened.rule
        || draft.name != opened.name
        || draft.mode != opened.mode
        || draft.auto_start != opened.auto_start
        || draft.auto_reconnect != opened.auto_reconnect
    {
        return true;
    }
    match draft.mode {
        ConnectionMode::Custom => {
            comparable(&draft.custom) != comparable(&opened.custom)
                || draft.pending_key != opened.pending_key
                || draft.pending_jump != opened.pending_jump
        }
        ConnectionMode::Host => js_trim(&draft.host_target) != opened.host_target,
    }
}

/// `customDraft`: the connection settings a tunnel keeps, as the host editor's sections
/// edit them.
pub fn custom_draft(tunnel: Option<&TunnelRecord>, prefill_target: Option<&str>) -> HostDraft {
    let options = tunnel.and_then(|tunnel| tunnel.ssh_options.as_ref());
    let target = tunnel.map(|tunnel| tunnel.target.as_str());
    let draft = blank_draft(
        match options {
            None => prefill_target.or(target).unwrap_or_default(),
            Some(_) => target.unwrap_or_default(),
        },
        "",
        Storage::Openssh,
    );
    let Some(options) = options else {
        return draft;
    };
    let keys = options
        .identity_files
        .as_ref()
        .is_some_and(|files| !files.is_empty());
    let jumps = options
        .proxy_jump
        .as_ref()
        .is_some_and(|hops| !hops.is_empty());
    HostDraft {
        alias_text: target.unwrap_or_default().to_owned(),
        user: options.user.clone().unwrap_or_default(),
        port: options
            .port
            .map(|port| port.to_string())
            .unwrap_or_default(),
        auth_mode: if options.password_only == Some(true) {
            AuthMode::Password
        } else if keys {
            AuthMode::Key
        } else {
            AuthMode::Default
        },
        identity_files: options.identity_files.clone().unwrap_or_default(),
        identities_only: Some(options.identities_only.unwrap_or(false)),
        forward_agent: options.forward_agent.unwrap_or(false),
        route_mode: if jumps {
            RouteMode::Jump
        } else {
            RouteMode::Direct
        },
        proxy_jump: options.proxy_jump.clone().unwrap_or_default(),
        ..draft
    }
}

/// `tunnelKeyProblem`: what keeps the chosen key files from being saved with the tunnel.
pub fn tunnel_key_problem(draft: &HostDraft, pending_key: &str) -> Option<&'static str> {
    if draft.auth_mode != AuthMode::Key {
        return None;
    }
    if !js_trim(pending_key).is_empty() {
        return Some("Add or clear the key file you typed");
    }
    if draft
        .identity_files
        .iter()
        .any(|file| !js_trim(file).is_empty())
    {
        None
    } else {
        Some("Select a key file")
    }
}

/// `tunnelJumpProblem`: what keeps the chosen jump hosts from being saved with the tunnel.
pub fn tunnel_jump_problem(draft: &HostDraft, pending_jump: &str) -> Option<&'static str> {
    if draft.route_mode != RouteMode::Jump {
        return None;
    }
    if !js_trim(pending_jump).is_empty() {
        return Some("Add or clear the jump host you typed");
    }
    if draft.proxy_jump.is_empty() {
        Some("Add a jump host")
    } else {
        None
    }
}

/// `customSshOptions`: the settings as the tunnel stores them. Jump hosts are saved only
/// for the route that uses them.
pub fn custom_ssh_options(draft: &HostDraft) -> TunnelSshOptions {
    let key = draft.auth_mode == AuthMode::Key;
    let user = js_trim(&draft.user);
    TunnelSshOptions {
        user: (!user.is_empty()).then(|| user.to_owned()),
        port: if draft.port.is_empty() {
            None
        } else {
            to_port(&draft.port)
        },
        identity_files: key.then(|| {
            draft
                .identity_files
                .iter()
                .map(|file| js_trim(file).to_owned())
                .filter(|file| !file.is_empty())
                .collect()
        }),
        identities_only: (key && draft.identities_only == Some(true)).then_some(true),
        forward_agent: draft.forward_agent.then_some(true),
        proxy_jump: (draft.route_mode == RouteMode::Jump && !draft.proxy_jump.is_empty())
            .then(|| draft.proxy_jump.clone()),
        password_only: (draft.auth_mode == AuthMode::Password).then_some(true),
    }
}

/// `authSummary`: beside "Authentication".
pub fn auth_summary(draft: &HostDraft) -> String {
    match draft.auth_mode {
        AuthMode::Password => "Password / interactive".to_owned(),
        AuthMode::Key => {
            let count = draft.identity_files.len();
            format!("{count} key file{}", if count == 1 { "" } else { "s" })
        }
        AuthMode::Default => "Agent & default keys".to_owned(),
    }
}

/// Beside "Jump hosts".
pub fn jump_summary(draft: &HostDraft) -> String {
    if draft.route_mode == RouteMode::Jump {
        format!("{} configured", draft.proxy_jump.len())
    } else {
        "Direct connection".to_owned()
    }
}

/// `HostSummary`: under a chosen host of the SSH configuration, its address in the
/// monospace face and how it signs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSummary {
    pub address: String,
    /// ` · 2 keys · 1 jump`, with an en space on either side of each dot.
    pub rest: String,
}

pub fn host_summary(host: &SshHostEntry) -> HostSummary {
    let resolved = &host.resolved;
    let keys = resolved.identity_files.len();
    let auth = if resolved.password_only {
        "Password".to_owned()
    } else if keys > 0 {
        format!("{keys} key{}", if keys == 1 { "" } else { "s" })
    } else {
        "Agent & default keys".to_owned()
    };
    let hops = resolved.proxy_jump.len();
    let mut rest = format!("\u{2002}·\u{2002}{auth}");
    if hops > 0 {
        rest.push_str(&format!(
            "\u{2002}·\u{2002}{hops} jump{}",
            if hops == 1 { "" } else { "s" }
        ));
    }
    HostSummary {
        address: format!(
            "{}{}:{}",
            resolved
                .user
                .as_deref()
                .filter(|user| !user.is_empty())
                .map(|user| format!("{user}@"))
                .unwrap_or_default(),
            resolved.hostname,
            resolved.port
        ),
        rest,
    }
}

/// The words of the dialog.
pub mod words {
    pub const ADD_TITLE: &str = "Add tunnel";
    pub const EDIT_TITLE: &str = "Edit tunnel";
    pub const DESCRIPTION: &str = "Saved locally. Runs without an open terminal.";
    pub const SAVE: &str = "Save";
    pub const SAVE_AND_START: &str = "Save & start";
    pub const SAVE_AND_RESTART: &str = "Save & restart";
    pub const NAME_LABEL: &str = "Tunnel name";
    pub const NAME_OPTIONAL: &str = " (optional)";
    pub const NAME_PLACEHOLDER: &str = "Production database";
    pub const HOST_LABEL: &str = "SSH host";
    pub const HOSTNAME_LABEL: &str = "SSH hostname";
    pub const TO_CUSTOM: &str = "Custom SSH";
    pub const TO_HOST: &str = "Configured host";
    pub const HOST_PLACEHOLDER: &str = "Select a host or type an address";
    pub const HOST_MISSING: &str = "Choose or enter an SSH host";
    pub const HOST_LINKED: &str = "Linked to your SSH configuration";
    pub const HOST_UNLISTED: &str = "Uses keys and jump hosts from your SSH config.";
    pub const HOSTNAME_PLACEHOLDER: &str = "Hostname or IP address";
    pub const HOSTNAME_SPACES: &str = "Remove spaces from the hostname";
    pub const HOSTNAME_MISSING: &str = "Enter a hostname";
    pub const USER_LABEL: &str = "User";
    pub const USER_PLACEHOLDER: &str = "Current user";
    pub const PORT_LABEL: &str = "SSH port";
    pub const PORT_PLACEHOLDER: &str = "22";
    pub const AUTHENTICATION: &str = "Authentication";
    pub const AUTHENTICATION_NOTE: &str = "When the tunnel starts, you can save your SSH password in the vault. Passphrases and 2FA codes are never saved.";
    pub const JUMP_HOSTS: &str = "Jump hosts";
    pub const AUTO_START: &str = "Start when Muxus starts";
    pub const AUTO_RECONNECT: &str = "Reconnect automatically";
    pub const UNATTENDED_NOTE: &str =
        "Start the tunnel manually if sign-in requires a passphrase, 2FA or host key confirmation.";
    pub const DISCARD_TITLE: &str = "Discard changes?";
    pub const DISCARD_DESCRIPTION: &str = "The tunnel has unsaved changes.";
    pub const DISCARD_CONFIRM: &str = "Discard";
    /// Under a host that connects with the computer's `ssh`, after
    /// `SYSTEM_OPENSSH_UNAVAILABLE`.
    pub const SYSTEM_OPENSSH_HINT: &str = ". Use this host’s forwarding settings.";
}

#[cfg(test)]
mod tests {
    //! `tests/unit/client/tunnel-draft.test.ts`, and what the editor saves.

    use muxus_core::api::ForwardType;

    use super::*;

    fn tunnel(ssh_options: Option<TunnelSshOptions>) -> TunnelRecord {
        TunnelRecord {
            id: "db".into(),
            name: None,
            target: "db.example".into(),
            ssh_options,
            kind: ForwardType::Local,
            bind_port: 5432,
            target_host: Some("localhost".into()),
            target_port: Some(5432),
            auto_start: false,
            auto_reconnect: false,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn jumps() -> TunnelSshOptions {
        TunnelSshOptions {
            user: Some("deploy".into()),
            proxy_jump: Some(vec!["jump@bastion".into(), "edge".into()]),
            ..TunnelSshOptions::default()
        }
    }

    #[test]
    fn opens_a_saved_tunnel_on_the_route_it_has() {
        let saved = custom_draft(Some(&tunnel(Some(jumps()))), None);
        assert_eq!(saved.route_mode, RouteMode::Jump);
        let options = custom_ssh_options(&saved);
        assert_eq!(options.user.as_deref(), Some("deploy"));
        assert_eq!(options.proxy_jump, jumps().proxy_jump);
        assert_eq!(options, jumps());
        assert_eq!(
            custom_draft(Some(&tunnel(Some(TunnelSshOptions::default()))), None).route_mode,
            RouteMode::Direct
        );
    }

    #[test]
    fn drops_them_for_a_direct_connection() {
        let saved = custom_draft(Some(&tunnel(Some(jumps()))), None);
        let direct = HostDraft {
            route_mode: RouteMode::Direct,
            ..saved
        };
        assert_eq!(custom_ssh_options(&direct).proxy_jump, None);
    }

    #[test]
    fn waits_for_a_host_that_was_typed_but_not_added_and_for_one_at_all() {
        let saved = custom_draft(Some(&tunnel(Some(jumps()))), None);
        assert_eq!(tunnel_jump_problem(&saved, ""), None);
        assert_eq!(
            tunnel_jump_problem(&saved, "jump@10.0.0.1"),
            Some("Add or clear the jump host you typed")
        );
        assert_eq!(
            tunnel_jump_problem(
                &HostDraft {
                    proxy_jump: Vec::new(),
                    ..saved.clone()
                },
                ""
            ),
            Some("Add a jump host")
        );
        assert_eq!(
            tunnel_jump_problem(
                &HostDraft {
                    route_mode: RouteMode::Direct,
                    ..saved
                },
                "jump@10.0.0.1"
            ),
            None
        );
    }

    #[test]
    fn waits_for_a_file_that_was_typed_but_not_added_and_for_one_at_all() {
        let options = TunnelSshOptions {
            identity_files: Some(vec!["~/.ssh/id_db".into()]),
            ..TunnelSshOptions::default()
        };
        let saved = custom_draft(Some(&tunnel(Some(options))), None);
        assert_eq!(saved.auth_mode, AuthMode::Key);
        assert_eq!(tunnel_key_problem(&saved, ""), None);
        assert_eq!(
            tunnel_key_problem(&saved, "~/.ssh/id_new"),
            Some("Add or clear the key file you typed")
        );
        assert_eq!(
            tunnel_key_problem(
                &HostDraft {
                    identity_files: Vec::new(),
                    ..saved.clone()
                },
                ""
            ),
            Some("Select a key file")
        );
        assert_eq!(
            tunnel_key_problem(
                &HostDraft {
                    auth_mode: AuthMode::Default,
                    ..saved
                },
                "~/.ssh/id_new"
            ),
            None
        );
    }

    fn opened() -> TunnelDraft {
        TunnelDraft {
            rule: forward_draft(Some(&rule_of(&tunnel(Some(jumps()))))),
            name: String::new(),
            mode: ConnectionMode::Host,
            host_target: "web".into(),
            custom: custom_draft(None, Some("web")),
            pending_key: String::new(),
            pending_jump: String::new(),
            auto_start: false,
            auto_reconnect: false,
        }
    }

    #[test]
    fn loses_nothing_while_the_fields_say_what_they_did() {
        let opened = opened();
        assert!(!tunnel_draft_changed(&opened, &opened));
        let named = TunnelDraft {
            name: "x".into(),
            ..opened.clone()
        };
        assert!(!tunnel_draft_changed(&named, &named.clone()));
        assert!(!tunnel_draft_changed(
            &TunnelDraft {
                host_target: "web ".into(),
                ..opened.clone()
            },
            &opened
        ));
    }

    #[test]
    fn loses_a_port_a_name_a_host_or_a_switch() {
        let opened = opened();
        let mut port = opened.clone();
        port.rule.bind_port = "8080".into();
        assert!(tunnel_draft_changed(&port, &opened));
        assert!(tunnel_draft_changed(
            &TunnelDraft {
                name: "db".into(),
                ..opened.clone()
            },
            &opened
        ));
        assert!(tunnel_draft_changed(
            &TunnelDraft {
                host_target: "db".into(),
                ..opened.clone()
            },
            &opened
        ));
        assert!(tunnel_draft_changed(
            &TunnelDraft {
                auto_start: true,
                ..opened.clone()
            },
            &opened
        ));
    }

    #[test]
    fn counts_only_the_connection_that_is_chosen() {
        let opened = opened();
        let mut typed = opened.clone();
        typed.custom.user = "ops".into();
        assert!(!tunnel_draft_changed(&typed, &opened));
        let custom = TunnelDraft {
            mode: ConnectionMode::Custom,
            ..opened.clone()
        };
        assert!(tunnel_draft_changed(
            &TunnelDraft {
                mode: ConnectionMode::Custom,
                ..typed
            },
            &custom
        ));
        assert!(!tunnel_draft_changed(
            &TunnelDraft {
                host_target: "db".into(),
                ..custom.clone()
            },
            &custom
        ));
        // What is typed into a section's field but not added is a change too, and the
        // choice of a sign-in that sets nothing about key files is not.
        assert!(tunnel_draft_changed(
            &TunnelDraft {
                pending_jump: "edge".into(),
                ..custom.clone()
            },
            &custom
        ));
        let mut same = custom.clone();
        same.custom.identities_only = Some(false);
        assert!(!tunnel_draft_changed(&same, &custom));
    }

    #[test]
    fn opens_on_a_saved_tunnel_or_a_host_to_start_from() {
        let config = TunnelDraft::new(&TunnelEditorState {
            tunnel: Some(tunnel(None)),
            prefill_target: None,
        });
        assert_eq!(config.mode, ConnectionMode::Host);
        assert_eq!(config.host_target, "db.example");
        assert_eq!(config.rule.bind_port, "5432");
        assert_eq!(config.server(), "db.example");

        let custom = TunnelDraft::new(&TunnelEditorState {
            tunnel: Some(tunnel(Some(jumps()))),
            prefill_target: None,
        });
        assert_eq!(custom.mode, ConnectionMode::Custom);
        assert_eq!(custom.host_target, "");
        assert_eq!(custom.custom.alias_text, "db.example");
        assert_eq!(auth_summary(&custom.custom), "Agent & default keys");
        assert_eq!(jump_summary(&custom.custom), "2 configured");

        let new = TunnelDraft::new(&TunnelEditorState {
            tunnel: None,
            prefill_target: Some("web-01".into()),
        });
        assert_eq!(new.host_target, "web-01");
        assert_eq!(new.custom.alias_text, "web-01");
        assert_eq!(new.rule, forward_draft(None));
        assert_eq!(jump_summary(&new.custom), "Direct connection");
        assert!(new.connection_ok(false));
        assert!(!new.connection_ok(true));
    }

    #[test]
    fn checks_the_connection_before_it_saves() {
        let mut draft = TunnelDraft::new(&TunnelEditorState {
            tunnel: Some(tunnel(Some(jumps()))),
            prefill_target: None,
        });
        assert!(draft.connection_ok(false));
        draft.pending_jump = "edge-2".into();
        assert_eq!(
            draft.jump_problem(),
            Some("Add or clear the jump host you typed")
        );
        assert!(!draft.connection_ok(false));
        draft.pending_jump.clear();
        draft.custom.alias_text = "two words".into();
        assert!(draft.invalid_hostname());
        assert!(!draft.connection_ok(false));
        draft.custom.alias_text = " db.example ".into();
        assert!(!draft.invalid_hostname());
        draft.custom.port = "70000".into();
        assert!(!draft.connection_ok(false));
        draft.custom.port = "2222".into();
        draft.custom.auth_mode = AuthMode::Key;
        assert_eq!(draft.key_problem(), Some("Select a key file"));
        assert!(!draft.connection_ok(false));
        draft.custom.identity_files = vec![" ~/.ssh/id_db ".into()];
        assert!(draft.connection_ok(false));

        draft.name = "  Postgres ".into();
        draft.auto_reconnect = true;
        let rule = ConfigForward {
            kind: ForwardType::Dynamic,
            bind_port: 1080,
            target_host: None,
            target_port: None,
        };
        assert_eq!(
            serde_json::to_value(draft.input(Some("db"), &rule)).unwrap(),
            serde_json::json!({
                "id": "db", "name": "Postgres", "target": "db.example",
                "sshOptions": {
                    "user": "deploy", "port": 2222, "identityFiles": ["~/.ssh/id_db"],
                    "proxyJump": ["jump@bastion", "edge"],
                },
                "type": "dynamic", "bindPort": 1080,
                "autoStart": false, "autoReconnect": true,
            })
        );
        // A host of the configuration keeps its settings there.
        draft.mode = ConnectionMode::Host;
        draft.host_target = " bastion ".into();
        draft.name = " ".into();
        let input = draft.input(None, &rule);
        assert_eq!(
            (
                input.id,
                input.name,
                input.target.as_str(),
                input.ssh_options
            ),
            (None, None, "bastion", None)
        );
    }

    #[test]
    fn says_how_a_configured_host_signs_in() {
        let host: SshHostEntry = serde_json::from_value(serde_json::json!({
            "alias": "db-primary",
            "aliases": ["db-primary"],
            "file": "/home/u/.ssh/config",
            "options": {},
            "resolved": {
                "hostname": "10.20.0.5", "port": 22, "user": "postgres",
                "identityFiles": ["~/.ssh/a", "~/.ssh/b"], "certificateFiles": [],
                "identitiesOnly": false, "forwardAgent": false,
                "proxyJump": ["bastion"], "forwards": [], "passwordOnly": false
            }
        }))
        .unwrap();
        assert_eq!(
            host_summary(&host),
            HostSummary {
                address: "postgres@10.20.0.5:22".into(),
                rest: "\u{2002}·\u{2002}2 keys\u{2002}·\u{2002}1 jump".into(),
            }
        );
        let mut plain = host.clone();
        plain.resolved.user = None;
        plain.resolved.identity_files.clear();
        plain.resolved.proxy_jump.clear();
        assert_eq!(
            host_summary(&plain),
            HostSummary {
                address: "10.20.0.5:22".into(),
                rest: "\u{2002}·\u{2002}Agent & default keys".into(),
            }
        );
        plain.resolved.password_only = true;
        assert_eq!(host_summary(&plain).rest, "\u{2002}·\u{2002}Password");
    }
}
