//! Port of `tests/unit/server/session-recorder.test.ts`. The history store
//! is the in-memory sink; the TypeScript test used the real store.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::api::{
    SessionEndStatus, SessionLineTimestamp, SessionLogDirection, SessionLogFileSettings,
    SessionLogStatus, SessionLoggingPolicy,
};
use muxus_core::protocol::{
    LocalProfile, SerialProfile, SshProfile, TelnetProfile, TerminalProfile,
};
use muxus_session::logging::{
    Clock, ManualClock, MemoryHistory, RecorderConfig, SessionLoggingPatch, SessionLoggingState,
    SessionRecorder, SystemClock, TerminalTextNormalizer, session_profile_identity,
};

fn policy(enabled: bool, capture_input: bool) -> SessionLoggingPolicy {
    SessionLoggingPolicy {
        profile_key: "*".into(),
        enabled,
        capture_input,
        max_part_bytes: 5 * 1024 * 1024,
        max_parts: 10,
        log_to_file: false,
        overridden: false,
    }
}

fn ssh(target: &str) -> TerminalProfile {
    TerminalProfile::Ssh(serde_json::from_value(serde_json::json!({ "target": target })).unwrap())
}

fn recorder(
    history: &MemoryHistory,
    policy: SessionLoggingPolicy,
    profile: &TerminalProfile,
    title: Option<&str>,
    clock: Arc<dyn Clock>,
) -> SessionRecorder {
    SessionRecorder::start(RecorderConfig {
        history: Arc::new(history.clone()),
        policy,
        file_settings: Arc::new(|| SessionLogFileSettings {
            directory: Some("/nonexistent/muxus-test".into()),
            filename_pattern: "{host}.log".into(),
            timestamps: false,
        }),
        home: PathBuf::from("/nonexistent/home"),
        identity: session_profile_identity(profile),
        title: title.map(str::to_string),
        clock,
        carried: None,
    })
}

fn enable() -> SessionLoggingPatch {
    SessionLoggingPatch {
        enabled: Some(true),
        ..SessionLoggingPatch::default()
    }
}

fn disable() -> SessionLoggingPatch {
    SessionLoggingPatch {
        enabled: Some(false),
        ..SessionLoggingPatch::default()
    }
}

fn stamp(offset: u64, recorded_at: &str) -> SessionLineTimestamp {
    SessionLineTimestamp {
        offset,
        recorded_at: recorded_at.into(),
    }
}

#[test]
fn persists_line_times_through_delayed_snapshots_and_coalesced_batches() {
    let history = MemoryHistory::new();
    let clock = ManualClock::at("2026-09-24T09:59:00.000Z");
    let recorder = recorder(
        &history,
        policy(false, false),
        &TerminalProfile::Local(LocalProfile::default()),
        None,
        Arc::new(clock.clone()),
    );
    recorder.set_state(&enable());
    clock.set_iso("2026-09-24T10:00:00.000Z");
    recorder.output(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n");
    clock.set_iso("2026-09-24T10:00:05.000Z");
    recorder.output(b"six\r\n");
    clock.set_iso("2026-09-24T11:00:00.000Z");
    recorder.end(SessionEndStatus::Completed);

    let session = history
        .session(recorder.state().session_id.as_deref().unwrap())
        .unwrap();
    let output: Vec<_> = session
        .events
        .iter()
        .filter(|event| event.direction == SessionLogDirection::Output)
        .collect();
    assert_eq!(
        output
            .iter()
            .map(|event| event.text.as_str())
            .collect::<String>(),
        "one\ntwo\nthree\nfour\nfive\nsix\n"
    );
    let times: Vec<&str> = output
        .iter()
        .flat_map(|event| event.line_timestamps.as_ref().unwrap())
        .map(|stamp| stamp.recorded_at.as_str())
        .collect();
    let mut expected = vec!["2026-09-24T10:00:00.000Z"; 5];
    expected.push("2026-09-24T10:00:05.000Z");
    assert_eq!(times, expected);
    let offsets: Vec<u64> = output[0]
        .line_timestamps
        .as_ref()
        .unwrap()
        .iter()
        .map(|stamp| stamp.offset)
        .collect();
    assert_eq!(offsets, vec![0, 4]);
}

#[test]
fn keeps_receive_times_across_redraws_split_utf8_and_delayed_drains() {
    let mut normalizer = TerminalTextNormalizer::default();
    normalizer.write(b"prompt> ", "2026-09-24T10:00:00.000Z");
    normalizer.write(b"status\r\nloading 1%", "2026-09-24T10:00:02.000Z");
    normalizer.write(b"\r\x1b[2Kready\r\n", "2026-09-24T10:00:03.000Z");
    let unicode = "✓".as_bytes();
    normalizer.write(&unicode[..1], "2026-09-24T10:00:04.000Z");
    normalizer.write(&unicode[1..], "2026-09-24T10:00:05.000Z");
    assert_eq!(normalizer.finish(), "prompt> status\nready\n✓");
    assert_eq!(
        normalizer.take_line_timestamps(),
        vec![
            stamp(0, "2026-09-24T10:00:02.000Z"),
            stamp(15, "2026-09-24T10:00:03.000Z"),
            stamp(21, "2026-09-24T10:00:05.000Z"),
        ]
    );
}

#[test]
fn does_not_create_a_session_log_until_logging_is_explicitly_enabled() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(false, false),
        &ssh("production"),
        Some("Production"),
        Arc::new(SystemClock),
    );
    recorder.output(b"must not be retained\r\n");
    recorder.end(SessionEndStatus::Completed);
    assert_eq!(
        recorder.state(),
        SessionLoggingState {
            enabled: false,
            paused: false,
            capture_input: false,
            ..SessionLoggingState::default()
        }
    );
    assert!(history.sessions().is_empty());
}

#[test]
fn starts_and_stops_distinct_history_sessions_without_interrupting_the_terminal() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(false, false),
        &ssh("production"),
        Some("Production"),
        Arc::new(SystemClock),
    );
    recorder.output(b"before logging\r\n");
    recorder.set_state(&enable());
    let first = recorder.state().session_id.unwrap();
    recorder.output(b"first recording\r\n");
    recorder.set_state(&disable());
    recorder.output(b"between recordings\r\n");
    recorder.set_state(&enable());
    let second = recorder.state().session_id.unwrap();
    recorder.output(b"second recording\r\n");
    recorder.end(SessionEndStatus::Completed);

    assert_ne!(first, second);
    let first_transcript = history.session(&first).unwrap().transcript();
    let second_transcript = history.session(&second).unwrap().transcript();
    assert!(first_transcript.contains("first recording\n"));
    assert!(first_transcript.contains("Session logging stopped."));
    assert!(!first_transcript.contains("before logging"));
    assert!(!first_transcript.contains("between recordings"));
    assert!(second_transcript.contains("second recording\n"));
    assert!(!second_transcript.contains("between recordings"));
    assert_eq!(
        history.session(&first).unwrap().status,
        SessionLogStatus::Completed
    );
}

#[test]
fn renames_the_active_record_when_the_tab_is_renamed() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(false, false),
        &ssh("production"),
        Some("Production"),
        Arc::new(SystemClock),
    );
    recorder.set_state(&enable());
    let first = recorder.state().session_id.unwrap();
    recorder.set_title("Pre-change");
    assert_eq!(history.session(&first).unwrap().title, "Pre-change");

    // A stopped record keeps its title; the next one starts with the new one.
    recorder.set_state(&disable());
    recorder.set_title("Post-change");
    recorder.set_state(&enable());
    let second = recorder.state().session_id.unwrap();
    assert_eq!(history.session(&first).unwrap().title, "Pre-change");
    assert_eq!(history.session(&second).unwrap().title, "Post-change");

    // A blank title falls back to the host, and nothing changes after the end.
    recorder.set_title("   ");
    assert_eq!(history.session(&second).unwrap().title, "production");
    recorder.end(SessionEndStatus::Completed);
    recorder.set_title("After the session");
    assert_eq!(history.session(&second).unwrap().title, "production");
}

#[test]
fn suppresses_input_by_default_and_honors_pause_resume_at_runtime() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("production"),
        Some("Production"),
        Arc::new(SystemClock),
    );
    recorder.input(b"secret-token");
    recorder.output(b"\x1b[31mvisible error\x1b[0m\r\n");
    recorder.set_state(&SessionLoggingPatch {
        paused: Some(true),
        ..SessionLoggingPatch::default()
    });
    recorder.output(b"not retained");
    recorder.set_state(&SessionLoggingPatch {
        paused: Some(false),
        capture_input: Some(true),
        ..SessionLoggingPatch::default()
    });
    recorder.input(b"safe-command\n");
    recorder.end(SessionEndStatus::Completed);

    let session = history
        .session(recorder.state().session_id.as_deref().unwrap())
        .unwrap();
    let transcript = session.transcript();
    assert!(transcript.contains("visible error\n"));
    assert!(transcript.contains("Session logging paused."));
    assert!(transcript.contains("Session logging resumed."));
    assert!(transcript.contains("safe-command\n"));
    assert!(!transcript.contains("secret-token"));
    assert!(!transcript.contains("not retained"));
    assert_eq!(session.status, SessionLogStatus::Completed);
    assert!(session.capture_input);
    // Raw bytes keep the colours for exact export.
    let raw: Vec<u8> = session
        .events
        .iter()
        .flat_map(|event| event.raw.clone())
        .collect();
    assert!(String::from_utf8_lossy(&raw).contains("\x1b[31mvisible error"));
}

#[test]
fn suspends_logging_when_the_history_queue_is_full_and_says_so() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("production"),
        None,
        Arc::new(SystemClock),
    );
    let seen: Arc<Mutex<Vec<SessionLoggingState>>> = Arc::default();
    let sink = seen.clone();
    recorder.on_state_change(move |state| sink.lock().unwrap().push(state));
    history.refuse_appends(true);
    recorder.system("Connected.");
    let state = recorder.state();
    assert!(!state.enabled);
    assert_eq!(
        state.warning.as_deref(),
        Some("Session logging suspended: the history write queue is full.")
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(
        history
            .session(state.session_id.as_deref().unwrap())
            .unwrap()
            .status,
        SessionLogStatus::Failed
    );
}

#[test]
fn suspends_logging_when_the_store_reports_a_failure_later() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("production"),
        None,
        Arc::new(SystemClock),
    );
    let seen: Arc<Mutex<Vec<SessionLoggingState>>> = Arc::default();
    let sink = seen.clone();
    recorder.on_state_change(move |state| sink.lock().unwrap().push(state));
    let id = recorder.state().session_id.unwrap();
    history.fail(&id, "disk full");
    assert_eq!(recorder.state().warning.as_deref(), Some("disk full"));
    assert_eq!(
        seen.lock().unwrap().last().unwrap().warning.as_deref(),
        Some("disk full")
    );
    // A failure after the record finished is not news.
    recorder.set_state(&enable());
    let next = recorder.state().session_id.unwrap();
    history.fail(&id, "late");
    assert_eq!(recorder.state().session_id.as_deref(), Some(next.as_str()));
    assert!(recorder.state().enabled);
}

#[test]
fn assigns_stable_policy_keys_to_saved_and_ad_hoc_hosts() {
    assert_eq!(
        session_profile_identity(&ssh("edge")).profile_key,
        "ssh:edge"
    );
    let saved_ssh: SshProfile = serde_json::from_value(serde_json::json!({
        "profileId": "saved-ssh-1", "target": "edge.example.test", "useConfig": false
    }))
    .unwrap();
    assert_eq!(
        session_profile_identity(&TerminalProfile::Ssh(saved_ssh)).profile_key,
        "profile:saved-ssh-1"
    );
    let telnet = TelnetProfile {
        profile_id: Some("saved-1".into()),
        host: "router".into(),
        port: 23,
    };
    let identity = session_profile_identity(&TerminalProfile::Telnet(telnet));
    assert_eq!(
        (identity.profile_key.as_str(), identity.host.as_str()),
        ("profile:saved-1", "router:23")
    );
    let serial = SerialProfile::new("/dev/ttyUSB0");
    assert_eq!(
        session_profile_identity(&TerminalProfile::Serial(serial)).profile_key,
        "serial:/dev/ttyUSB0"
    );
    let local = session_profile_identity(&TerminalProfile::Local(LocalProfile::default()));
    assert_eq!(
        (local.profile_key.as_str(), local.host.as_str()),
        ("local", "Local shell")
    );
}

#[test]
fn strips_split_ansi_and_osc_payloads_while_preserving_readable_line_breaks() {
    let mut normalizer = TerminalTextNormalizer::default();
    let now = "2026-01-01T00:00:00.000Z";
    let chunks = [
        normalizer.write(b"one\r\n\x1b[31", now),
        normalizer.write(b"mred\x1b[0m \x1b]0;sec", now),
        normalizer.write(b"ret title\x07two\r\nthree", now),
        normalizer.finish(),
    ];
    assert_eq!(chunks.concat(), "one\nred two\nthree");
}

#[test]
fn keeps_only_the_visible_zsh_command_when_prompts_and_partial_line_markers_redraw() {
    let mut normalizer = TerminalTextNormalizer::default();
    let now = "2026-01-01T00:00:00.000Z";
    let chunks = [
        normalizer.write("~          14:10:57\r\n❯ lll".as_bytes(), now),
        normalizer.write("\r\x1b[K❯ ll\r\ntotal 271M\r\n".as_bytes(), now),
        normalizer.write(b"%                 \r", now),
        normalizer.write("~          14:10:59\r\n❯ ppwd".as_bytes(), now),
        normalizer.write("\r\x1b[K❯ pwd\r\n/home/flschwar\r\n".as_bytes(), now),
        normalizer.finish(),
    ];
    let transcript = chunks.concat();
    assert_eq!(
        transcript,
        "~          14:10:57\n❯ ll\ntotal 271M\n~          14:10:59\n❯ pwd\n/home/flschwar\n"
    );
    assert!(!transcript.contains("lll"));
    assert!(!transcript.contains("ppwd"));
    assert!(!transcript.contains('%'));
}

#[test]
fn reconciles_carriage_return_progress_updates_instead_of_duplicating_them() {
    let mut normalizer = TerminalTextNormalizer::default();
    normalizer.write(
        b"Downloading 10%\rDownloading 100%\r\n",
        "2026-01-01T00:00:00.000Z",
    );
    assert_eq!(normalizer.finish(), "Downloading 100%\n");
}

#[test]
fn applies_cursor_and_erase_operations() {
    let now = "2026-01-01T00:00:00.000Z";
    let mut normalizer = TerminalTextNormalizer::default();
    normalizer.write(b"abcdef\x1b[3D\x1b[1PX\x1b[2@\x1b[1G>\r\n", now);
    normalizer.write(b"tab\there\r\n", now);
    normalizer.write(b"\x1b[?25lhidden cursor\x1b[?25h\x1b7 saved\x1b8!\r\n", now);
    normalizer.write(b"gone\x1b[2K\r\n", now);
    assert_eq!(
        normalizer.finish(),
        ">bcX  f\ntab     here\nhidden cursor!saved\n"
    );
    // A clear commits the screen and starts a fresh one.
    let mut cleared = TerminalTextNormalizer::default();
    assert_eq!(
        cleared.write(b"old\r\nscreen\x1b[2J\x1b[Hnew", now),
        "old\nscreen"
    );
    assert_eq!(cleared.finish(), "new");
    // Absurd cursor moves are clamped instead of allocating without end.
    let mut huge = TerminalTextNormalizer::default();
    let committed = huge.write(b"x\x1b[999999999999B", now);
    assert_eq!(committed.matches('\n').count(), 4_096 - 4);
    assert_eq!(huge.finish(), "");
}

#[test]
fn repeated_huge_cursor_moves_stay_within_reach_of_a_screen() {
    let now = "2026-01-01T00:00:00.000Z";
    // Moving down again and again within one write stops at the clamp.
    let mut down = TerminalTextNormalizer::default();
    let committed = down.write("\x1b[65535B".repeat(100).as_bytes(), now);
    assert_eq!(committed.matches('\n').count(), 4_096 - 4);
    // So does moving right before every character: only the text itself goes further.
    let mut right = TerminalTextNormalizer::default();
    right.write("\x1b[65535Cx".repeat(100).as_bytes(), now);
    let line = right.finish();
    assert_eq!(line.chars().count(), 4_096 + 100);
    assert_eq!(line.trim_start(), "x".repeat(100));
    // Inserted blanks push text off the right margin instead of widening the line.
    let mut insert = TerminalTextNormalizer::default();
    insert.write("ab\x1b[1G\x1b[65535@".repeat(100).as_bytes(), now);
    insert.write(b"cd", now);
    assert_eq!(insert.finish(), "cd");
}

/// The transcript of output read in these chunks, and where its timed lines start.
fn normalized(chunks: &[&[u8]]) -> (String, Vec<u64>) {
    let mut normalizer = TerminalTextNormalizer::default();
    let mut transcript = String::new();
    let mut units = 0u64;
    let mut line_offsets = Vec::new();
    let mut take = |normalizer: &mut TerminalTextNormalizer, text: String| {
        for stamp in normalizer.take_line_timestamps() {
            line_offsets.push(units + stamp.offset);
        }
        units += text.encode_utf16().count() as u64;
        transcript.push_str(&text);
    };
    for chunk in chunks {
        let text = normalizer.write(chunk, "2026-09-24T10:00:00.000Z");
        take(&mut normalizer, text);
    }
    let text = normalizer.finish();
    take(&mut normalizer, text);
    (transcript, line_offsets)
}

fn expect_same_however_split(output: &str) {
    let bytes = output.as_bytes();
    let whole = normalized(&[bytes]);
    for cut in 1..bytes.len() {
        assert_eq!(
            normalized(&[&bytes[..cut], &bytes[cut..]]),
            whole,
            "{output:?} cut at {cut}"
        );
    }
    let single: Vec<&[u8]> = bytes.chunks(1).collect();
    assert_eq!(normalized(&single), whole, "{output:?} byte by byte");
}

#[test]
fn copies_runs_of_text_over_past_and_between_other_characters_as_a_screen_would() {
    for (output, transcript) in [
        (
            "\x1b]0;title\x07\x1b[1;31;40;4mred\x1b[0m plain\r\n",
            "red plain\n",
        ),
        ("abcdef\rXY\r\n", "XYcdef\n"),
        ("ab\x7fcd\ta\x1b[5Cb\r\n", "abcd    a     b\n"),
        (
            "naïve café — 日本語 🎉!\x1b[2D?\r\n",
            "naïve café — 日本語 ?!\n",
        ),
        ("\x1bP1$r0m\x1b\\after dcs\x1b[2 q\r\n", "after dcs\n"),
        ("12345\x1b[3D\x1b[P\x1b[@-\x1b[X\r\n", "12- 5\n"),
        ("abc\x1b[2Gx\x1b[5`y\x1b[sz\x1b[u!\r\n", "axc y!\n"),
        ("top\r\nbottom\x1b[A\rT\x1b[B\rB\r\n", "Top\nBottom\n"),
        ("one\r\ntwo\x1b[F1\x1b[E2\r\n", "1ne\n2wo\n"),
        ("ab\r\ncd\x1b[1;2HX\x1b[2dY\x1b[fZ", "ZX\ncdY"),
        ("ab\r\ncd\x1b[A\x1b[Jx\r\n", "abx\n"),
        ("prompt$   \r\n", "prompt$\n"),
    ] {
        assert_eq!(normalized(&[output.as_bytes()]).0, transcript, "{output:?}");
        expect_same_however_split(output);
    }
}

#[test]
fn edits_inside_behind_and_at_the_end_of_a_row_as_a_screen_would() {
    for (output, transcript) in [
        ("\r\nabc\x08 \x08\x08 \x08d\r\n", "\nad\n"),
        ("abc\x1b[1K\r\nabc\x1b[2D\x1b[1Kz\r\n", "\n zc\n"),
        ("abc\x1b[3C\x1b[2@x\r\n", "abc   x\n"),
        ("abcdef\r\x1b[2C\x1b[K12\r\n", "ab12\n"),
        ("abcdef\rghijkl\rmnopqrst\r\n", "mnopqrst\n"),
        ("a🎉b\r\tc\r\n", "        c\n"),
        ("a🎉b\rxy\x1b[Kz🎉\r\n", "xyz🎉\n"),
        ("ab\x1b[5C日本\x1b[4DX\r\n", "ab   X 日本\n"),
        ("abc\x1b[9X\x1b[9P\x1b[2D\x1b[9X!\r\n", "a!\n"),
        ("tail   \x1b[Kx \t \r\n", "tail   x\n"),
        (
            "one\r\ntwo\r\nthree\x1b[2;2H\x1b[1Jz\x1b[4;1Hend",
            "\n zo\nthree\nend",
        ),
        ("\x1b7one\r\ntwo\x1b8ONE!\x1b[2B\r\n", "ONE!\ntwo\n"),
        ("old screen\x1b[2Jnew\x1bcnewer\r\n", "old screennewer\n"),
    ] {
        assert_eq!(normalized(&[output.as_bytes()]).0, transcript, "{output:?}");
        expect_same_however_split(output);
    }
    let line = "x".repeat(5000);
    assert_eq!(
        normalized(&[format!("{line}\rab\x1b[4998C\x1b[Kc\x1b[2D\x1b[K!\r\n").as_bytes()]).0,
        format!("ab{}!\n", "x".repeat(4093))
    );
    assert_eq!(
        normalized(&[format!("{line}\r{line}yz\x08 \x08\r\n").as_bytes()]).0,
        format!("{line}y\n")
    );
}

#[test]
fn dates_a_line_by_the_last_text_written_to_it() {
    let mut normalizer = TerminalTextNormalizer::default();
    normalizer.write(b"ab", "2026-09-24T10:00:01.000Z");
    normalizer.write(b"c", "2026-09-24T10:00:02.000Z");
    normalizer.write(b"\r\n", "2026-09-24T10:00:03.000Z");
    assert_eq!(normalizer.finish(), "abc\n");
    assert_eq!(
        normalizer.take_line_timestamps(),
        vec![stamp(0, "2026-09-24T10:00:02.000Z")]
    );
}

#[test]
fn reads_output_the_same_however_it_is_split_into_chunks() {
    for output in [
        "one\r\n\x1b[31mred\x1b[0m \x1b]0;secret title\x07two\r\nthree",
        "~          14:10:57\r\n❯ lll\r\x1b[K❯ ll\r\ntotal 271M\r\n%                 \r~          14:10:59\r\n❯ ppwd\r\x1b[K❯ pwd\r\n/home/flschwar\r\n",
        "prompt> status\r\nloading 1%\r\x1b[2Kready\r\n✓",
        "Downloading 10%\rDownloading 100%\r\n",
    ] {
        expect_same_however_split(output);
    }
}

/// One escape sequence must not make the reconciler allocate without end, which would take the
/// session (or the app) down as soon as history or a log file is on.
#[test]
fn keeps_the_cursor_within_reach_of_a_screen_whatever_count_the_host_sends() {
    for sequence in [
        "\x1b[1000000@",
        "\x1b[1000000C",
        "\x1b[1000000B",
        "\x1b[1000000;1000000H",
        // Beyond what a number holds at all.
        "\x1b[99999999999999999999999999B",
        "\x1b[99999999999999999999999999;99999999999999999999999999H",
    ] {
        let mut normalizer = TerminalTextNormalizer::default();
        let mut transcript = normalizer.write(
            format!("a{sequence}b\r\n").as_bytes(),
            "2026-09-24T10:00:00.000Z",
        );
        transcript.push_str(&normalizer.finish());
        assert!(
            transcript.encode_utf16().count() < 10_000,
            "{sequence:?} made {} characters",
            transcript.len()
        );
    }
    // A sequence that never ends keeps no more than the start of its parameters. A count of
    // that many digits is no number (JavaScript reads Infinity, which the reconciler takes
    // for none), so the cursor moves down by one.
    let mut endless = TerminalTextNormalizer::default();
    endless.write(b"\x1b[", "2026-09-24T10:00:00.000Z");
    for _ in 0..64 {
        endless.write(&[b'1'; 64 * 1024], "2026-09-24T10:00:00.000Z");
    }
    let mut transcript = endless.write(b"Bx\r\n", "2026-09-24T10:00:00.000Z");
    transcript.push_str(&endless.finish());
    assert_eq!(transcript, "\nx\n");
}

#[test]
fn counts_line_offsets_in_utf16_code_units() {
    let now = "2026-01-01T00:00:00.000Z";
    let mut normalizer = TerminalTextNormalizer::new(0);
    assert_eq!(normalizer.write("😀\r\nb\r\n".as_bytes(), now), "😀\nb\n");
    let offsets: Vec<u64> = normalizer
        .take_line_timestamps()
        .iter()
        .map(|stamp| stamp.offset)
        .collect();
    assert_eq!(offsets, vec![0, 3]);
}

#[tokio::test]
async fn flushes_coalesced_output_after_a_quarter_second_inside_a_runtime() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("production"),
        None,
        Arc::new(SystemClock),
    );
    let id = recorder.state().session_id.unwrap();
    for line in 0..10 {
        recorder.output(format!("line {line}\r\n").as_bytes());
    }
    let output_events = || {
        history
            .session(&id)
            .unwrap()
            .events
            .iter()
            .filter(|event| event.direction == SessionLogDirection::Output)
            .count()
    };
    assert_eq!(output_events(), 0);
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    // One coalesced batch, written without any further call.
    assert_eq!(output_events(), 1);
    recorder.end(SessionEndStatus::Completed);
}

/// A flood is recorded in full: the terminal waits while the history writer is behind, and
/// reads on when the writer says it has caught up.
#[tokio::test]
async fn holds_the_terminal_while_history_is_behind_and_lets_it_go_when_the_writer_caught_up() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("flood"),
        None,
        Arc::new(SystemClock),
    );
    // History keeps up: nothing to wait for.
    assert!(!recorder.history_behind());
    recorder.history_caught_up().await;

    history.fall_behind(true);
    assert!(recorder.history_behind());
    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        async move { recorder.history_caught_up().await }
    });
    while history.waiting() == 0 {
        tokio::task::yield_now().await;
    }
    assert!(!waiting.is_finished());
    history.fall_behind(false);
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the terminal reads on")
        .unwrap();
    assert_eq!(history.waiting(), 0);
    assert!(recorder.state().enabled);

    // Paused or stopped logging writes nothing, and holds nothing up.
    history.fall_behind(true);
    recorder.set_state(&SessionLoggingPatch {
        paused: Some(true),
        ..SessionLoggingPatch::default()
    });
    assert!(!recorder.history_behind());
    recorder.set_state(&disable());
    assert!(!recorder.history_behind());
    recorder.history_caught_up().await;
}

/// A writer that has stopped finishing writes must not hold the terminal for good: logging is
/// suspended and the terminal goes on.
#[tokio::test]
async fn suspends_logging_instead_of_holding_the_terminal_when_the_writer_stopped_responding() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("stalled"),
        None,
        Arc::new(SystemClock),
    );
    history.fall_behind(true);
    let waiting = tokio::spawn({
        let recorder = recorder.clone();
        async move { recorder.history_caught_up().await }
    });
    while history.waiting() == 0 {
        tokio::task::yield_now().await;
    }
    history.stall(true);
    tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("the terminal is given back")
        .unwrap();
    let state = recorder.state();
    assert!(!state.enabled);
    assert_eq!(
        state.warning.as_deref(),
        Some("Session logging suspended: the history writer stopped responding.")
    );
    assert_eq!(history.sessions()[0].status, SessionLogStatus::Failed);
}

/// Batches are bounded over all their pieces, so the writer's queue sees a flood as it comes.
#[test]
fn hands_a_flood_to_history_in_bounded_batches() {
    let history = MemoryHistory::new();
    let recorder = recorder(
        &history,
        policy(true, false),
        &ssh("batches"),
        None,
        Arc::new(SystemClock),
    );
    let chunk = [b'x'; 16 * 1024];
    for _ in 0..15 {
        recorder.output(&chunk);
    }
    // 240 KiB of output is still held for the quarter second; only the start marker is out.
    assert_eq!(history.sessions()[0].events.len(), 1);
    recorder.output(&chunk);
    let events = history.sessions()[0].events.clone();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].raw.len(), 256 * 1024);
}
