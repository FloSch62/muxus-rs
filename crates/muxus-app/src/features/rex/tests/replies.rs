//! `tests/unit/client/rex-replies.test.ts`. Its cases about the colors of a theme are the
//! terminal's, and are with `terminal_colors` there.

use serde_json::json;

use super::fixtures::{build, local};
use crate::features::rex::replies::{
    SequenceMarks, csi_asks, dcs_asks, is_graphics_reply, mutes_replies, osc_asks,
};
use crate::features::rex::tabs::{connect_in_rex, new_kept_session, rex_profile};
use crate::model::{local_profile, ssh_profile};
use muxus_core::environments::KeptTerminal;
use muxus_core::protocol::{LocalProfile, SessionProfile};
use muxus_core::rex::SessionServer;

const NONE: SequenceMarks<'static> = SequenceMarks::NONE;

fn prefix(prefix: char) -> SequenceMarks<'static> {
    SequenceMarks::prefix(prefix)
}

fn then(intermediates: &str) -> SequenceMarks<'_> {
    SequenceMarks::intermediates(intermediates)
}

// muteTerminalReplies

#[test]
fn takes_every_question_the_terminal_would_answer() {
    // Device attributes, status and cursor position, modes, name, keyboard flags, graphics.
    assert!(csi_asks(NONE, 'c', None));
    assert!(csi_asks(prefix('>'), 'c', None));
    assert!(csi_asks(prefix('='), 'c', None));
    assert!(csi_asks(NONE, 'n', Some(6)));
    assert!(csi_asks(prefix('?'), 'n', Some(996)));
    assert!(csi_asks(then("$"), 'p', Some(4)));
    let private_mode = SequenceMarks {
        prefix: Some('?'),
        intermediates: "$",
    };
    assert!(csi_asks(private_mode, 'p', Some(2026)));
    assert!(csi_asks(prefix('>'), 'q', None));
    assert!(csi_asks(prefix('?'), 'u', None));
    assert!(csi_asks(prefix('?'), 'S', Some(1)));
    // Settings and terminfo capabilities.
    assert!(dcs_asks(then("$"), 'q'));
    assert!(dcs_asks(then("+"), 'q'));
}

#[test]
fn lets_through_what_only_sets_something() {
    // Setting keyboard flags, soft reset, scrolling: same letters, other markers.
    assert!(!csi_asks(prefix('>'), 'u', Some(1)));
    assert!(!csi_asks(then("!"), 'p', None));
    assert!(!csi_asks(NONE, 'S', Some(3)));
    assert!(!csi_asks(NONE, 'm', Some(1)));
    // A sixel picture is a DCS q without the question's marker.
    assert!(!dcs_asks(NONE, 'q'));
}

#[test]
fn tells_a_window_report_from_the_other_window_operations() {
    for report in [11, 13, 14, 15, 16, 18, 19, 20, 21] {
        assert!(csi_asks(NONE, 't', Some(report)), "CSI {report} t");
    }
    // Saving and restoring the title, resizing: nothing is answered.
    assert!(!csi_asks(NONE, 't', Some(22)));
    assert!(!csi_asks(NONE, 't', Some(23)));
    assert!(!csi_asks(NONE, 't', Some(8)));
    assert!(!csi_asks(NONE, 't', None));
}

#[test]
fn takes_color_and_clipboard_questions_and_lets_the_settings_through() {
    assert!(osc_asks(10, "?"));
    assert!(osc_asks(11, "?"));
    assert!(osc_asks(12, "?"));
    assert!(osc_asks(4, "1;?"));
    assert!(osc_asks(4, "1;rgb:ff/00/00;2;?"));
    assert!(osc_asks(52, "c;?"));
    assert!(osc_asks(7501, "?"));

    assert!(!osc_asks(11, "rgb:00/00/00"));
    assert!(!osc_asks(4, "1;rgb:ff/00/00"));
    assert!(!osc_asks(52, "c;aGVsbG8/"));
    assert!(!osc_asks(7501, "state=working:app=make"));
    assert!(!osc_asks(0, "a title?"));
    assert!(!osc_asks(8, ";https://example.test/?q=1"));
}

// isGraphicsReply

#[test]
fn knows_the_answer_to_a_picture_from_what_a_person_types() {
    assert!(is_graphics_reply("\x1b_Gi=31;OK\x1b\\"));
    assert!(is_graphics_reply(
        "\x1b_Gi=1;OK\x1b\\\x1b_Gi=2;ENOENT:missing\x1b\\"
    ));
    assert!(!is_graphics_reply("ls -l\r"));
    assert!(!is_graphics_reply("\x1b[A"));
    assert!(!is_graphics_reply("\x1b_Gi=31;OK\x1b\\x"));
    assert!(!is_graphics_reply(""));
}

// Which tabs hold their answers back (`terminal-session.ts`).

#[test]
fn a_tab_of_a_kept_terminal_holds_its_answers_back_and_no_other_does() {
    let mut tabs = crate::state::tabs::TabsState::default();
    for server in [SessionServer::Rex, SessionServer::Tmux] {
        for host in [build(), local()] {
            let id = connect_in_rex(&mut tabs, &host, server);
            assert!(mutes_replies(tabs.tab(&id).unwrap().profile.as_ref()));
            let attached = rex_profile(&host, KeptTerminal::default(), server);
            assert!(mutes_replies(Some(&attached)));
        }
    }
    assert!(!mutes_replies(Some(&local_profile())));
    assert!(!mutes_replies(Some(&ssh_profile("build-01"))));
    assert!(!mutes_replies(None));
    // A shell in a container answers for itself.
    let in_container: SessionProfile = serde_json::from_value(json!({
        "kind": "local",
        "environment": { "kind": "container", "runtime": "docker", "container": "web" },
    }))
    .unwrap();
    assert!(!mutes_replies(Some(&in_container)));
    // A terminal that starts its session holds them back from its first byte on.
    let starting = SessionProfile::Local(LocalProfile {
        environment: Some(new_kept_session(SessionServer::Rex)),
        ..LocalProfile::default()
    });
    assert!(mutes_replies(Some(&starting)));
}
