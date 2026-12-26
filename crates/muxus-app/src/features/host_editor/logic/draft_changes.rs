//! Whether closing a host editor would lose something
//! (`client/src/components/host-editor/draft-changes.ts`).

use muxus_core::anti_idle::same_anti_idle_draft;
use muxus_core::paste_prompt::same_paste_prompt_wait_draft;
use muxus_session::login_sequence::editor::same_login_sequence_draft;

use super::draft::{AuthMode, HostDraft};
use super::forwards::forward_typed;
use super::native_draft::NativeHostDraft;
use super::session_logging::same_session_logging_draft;

/// Whether an SSH host's draft differs from what the editor opened with
/// (`hostDraftChanged`). `root_config` is the config file an empty `file` stands for, so
/// picking another file and going back changes nothing.
pub fn host_draft_changed(
    draft: &HostDraft,
    opened: &HostDraft,
    root_config: Option<&str>,
) -> bool {
    let comparable = |host: &HostDraft| HostDraft {
        file: if host.file.is_empty() {
            root_config.unwrap_or_default().to_owned()
        } else {
            host.file.clone()
        },
        // Every choice of a sign-in sets it, but it says something only about key files.
        identities_only: if host.auth_mode == AuthMode::Key {
            host.identities_only
        } else {
            None
        },
        ..host.clone()
    };
    ssh_draft_changed(&comparable(draft), &comparable(opened))
}

/// `draftChanged` for an SSH host: settings that keep what was typed while switched off are
/// the same when they would save the same.
pub fn ssh_draft_changed(draft: &HostDraft, opened: &HostDraft) -> bool {
    if !same_session_logging_draft(&draft.session_logging, &opened.session_logging)
        || !same_login_sequence_draft(&draft.login_sequence, &opened.login_sequence)
        || !same_paste_prompt_wait_draft(&draft.paste_prompt_wait, &opened.paste_prompt_wait)
        || !same_anti_idle_draft(&draft.anti_idle, &opened.anti_idle)
        // Only ports count as typed, so a rule's kind or destination alone is no change.
        || forward_typed(&draft.pending_forward)
        || forward_typed(&opened.pending_forward)
    {
        return true;
    }
    // Every other field is the same when it holds the same.
    let rest = HostDraft {
        session_logging: opened.session_logging,
        login_sequence: opened.login_sequence.clone(),
        paste_prompt_wait: opened.paste_prompt_wait.clone(),
        anti_idle: opened.anti_idle.clone(),
        pending_forward: opened.pending_forward.clone(),
        ..draft.clone()
    };
    rest != *opened
}

/// `draftChanged` for a Telnet or serial host.
pub fn native_draft_changed(draft: &NativeHostDraft, opened: &NativeHostDraft) -> bool {
    if !same_session_logging_draft(&draft.session_logging, &opened.session_logging)
        || !same_login_sequence_draft(&draft.login_sequence, &opened.login_sequence)
        || !same_paste_prompt_wait_draft(&draft.paste_prompt_wait, &opened.paste_prompt_wait)
        || !same_anti_idle_draft(&draft.anti_idle, &opened.anti_idle)
    {
        return true;
    }
    let rest = NativeHostDraft {
        session_logging: opened.session_logging,
        login_sequence: opened.login_sequence.clone(),
        paste_prompt_wait: opened.paste_prompt_wait.clone(),
        anti_idle: opened.anti_idle.clone(),
        ..draft.clone()
    };
    rest != *opened
}

#[cfg(test)]
mod tests {
    //! "changes that closing the editor would lose" of host-editor-draft.test.ts.

    use muxus_core::api::{
        ForwardType, HostBlockOptions, LoginSendStep, LoginSequenceStep, ResolvedHostSettings,
        SshHostEntry,
    };
    use muxus_session::login_sequence::editor::{LoginSequenceDraft, LoginSequenceMode};

    use super::*;
    use crate::features::host_editor::logic::draft::{
        SignInWay, Storage, blank_draft, draft_from_entry, sign_in_choice,
    };

    fn opened() -> HostDraft {
        draft_from_entry(
            &SshHostEntry {
                alias: "cloud".into(),
                aliases: vec!["cloud".into()],
                description: None,
                file: "/home/test/.ssh/config".into(),
                options: HostBlockOptions {
                    hostname: Some("cloud.example.test".into()),
                    identity_files: Some(vec!["~/.ssh/cloud".into()]),
                    certificate_files: Some(vec!["~/.ssh/cloud-cert.pub".into()]),
                    proxy_command: Some("cloudflared access ssh --hostname %h".into()),
                    ..HostBlockOptions::default()
                },
                resolved: ResolvedHostSettings::default(),
                metadata: None,
            },
            false,
        )
    }

    fn fresh() -> HostDraft {
        blank_draft("", "", Storage::Openssh)
    }

    #[test]
    fn finds_none_in_a_host_that_was_only_opened_or_changed_and_changed_back() {
        let opened = opened();
        assert!(!host_draft_changed(&opened, &opened, None));
        let changed = HostDraft {
            user: "ops".into(),
            ..opened.clone()
        };
        assert!(host_draft_changed(&changed, &opened, None));
        let back = HostDraft {
            user: opened.user.clone(),
            extras: Vec::new(),
            ..changed
        };
        assert!(!host_draft_changed(&back, &opened, None));
    }

    #[test]
    fn ignores_the_trace_that_trying_another_sign_in_leaves() {
        let opened = opened();
        let plain = HostDraft {
            auth_mode: AuthMode::Default,
            identities_only: None,
            ..opened.clone()
        };
        let mut back = plain.clone();
        sign_in_choice(&mut back, SignInWay::Password);
        sign_in_choice(&mut back, SignInWay::Default);
        assert!(!host_draft_changed(&back, &plain, None));
        // For key files it decides whether the agent is offered too, so there it counts.
        let exact = HostDraft {
            identities_only: Some(true),
            ..opened.clone()
        };
        assert!(host_draft_changed(&exact, &opened, None));
    }

    #[test]
    fn takes_the_main_config_file_for_the_file_a_new_host_goes_to_by_default() {
        let fresh = fresh();
        let root = "/home/test/.ssh/config";
        let in_root = HostDraft {
            file: root.into(),
            ..fresh.clone()
        };
        assert!(!host_draft_changed(&in_root, &fresh, Some(root)));
        let elsewhere = HostDraft {
            file: format!("{root}.d/work"),
            ..fresh.clone()
        };
        assert!(host_draft_changed(&elsewhere, &fresh, Some(root)));
    }

    #[test]
    fn counts_text_that_is_typed_but_not_added_yet() {
        let fresh = fresh();
        let typed: [fn(&mut HostDraft); 4] = [
            |d| d.pending_key = "x".into(),
            |d| d.pending_certificate = "x".into(),
            |d| d.pending_jump = "x".into(),
            |d| d.pending_fallback = "x".into(),
        ];
        for set in typed {
            let mut draft = fresh.clone();
            set(&mut draft);
            assert!(host_draft_changed(&draft, &fresh, None));
        }
        let mut port = fresh.clone();
        port.pending_forward.bind_port = "8080".into();
        assert!(host_draft_changed(&port, &fresh, None));
        let mut kind = fresh.clone();
        kind.pending_forward.kind = ForwardType::Remote;
        assert!(!host_draft_changed(&kind, &fresh, None));
    }

    #[test]
    fn does_not_count_steps_that_were_switched_off_again() {
        let fresh = fresh();
        let steps = vec![LoginSequenceStep::Send(LoginSendStep {
            id: "s".into(),
            text: "enable".into(),
            enter: true,
        })];
        let with = |mode: LoginSequenceMode| HostDraft {
            login_sequence: LoginSequenceDraft {
                mode,
                steps: steps.clone(),
            },
            ..fresh.clone()
        };
        assert!(ssh_draft_changed(&with(LoginSequenceMode::Custom), &fresh));
        assert!(!ssh_draft_changed(
            &with(LoginSequenceMode::Inherit),
            &fresh
        ));
    }
}
