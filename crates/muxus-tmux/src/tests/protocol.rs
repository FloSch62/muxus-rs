//! Port of `tests/unit/server/tmux.test.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use muxus_core::tmux::{
    LayoutDirection, ProgramStatus, SessionLayout, SessionServer, SplitSide, TmuxAction,
    TmuxActionResponse, TmuxMade, TmuxPane,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::{STAMP, eventually, has_all, id};
use crate::control::{
    TmuxControl, TmuxControlHandlers, TmuxErrorCode, TmuxStream, tmux_command, tmux_quote,
    unescape_output,
};
use crate::layout::{
    Cells, LayoutPane, TmuxLayout, TmuxSplit, fit_layout, layout_panes, parse_tmux_layout,
    to_session_layout,
};
use crate::listing::{
    SaidVersion, TMUX_LIST_FORMAT, TmuxListing, TmuxVersion, parse_tmux_list, parse_tmux_listing,
    parse_tmux_version, read_tmux, run_tmux_action, split_tmux_id, tmux_at_least, tmux_id,
    tmux_reading, tmux_unsupported,
};
use crate::probe::ProbeResult;
use crate::testing::{FakePane, FakeState, FakeTmux, tmux_words};

// --- a tmux command line -------------------------------------------------------

#[test]
fn leaves_plain_words_as_they_are_and_quotes_the_rest() {
    assert_eq!(
        tmux_command(&["list-panes", "-a", "-F", "x"]).expect("a line"),
        "list-panes -a -F x"
    );
    assert_eq!(
        tmux_command(&["send-keys", "-H", "-t", "%1", "6c"]).expect("a line"),
        "send-keys -H -t '%1' 6c"
    );
    assert_eq!(tmux_quote("").expect("quoted"), "''");
    assert_eq!(
        tmux_quote("it's #{x}; $HOME").expect("quoted"),
        r"'it'\''s #{x}; $HOME'"
    );
}

#[test]
fn has_no_place_for_a_line_break_which_would_start_another_command() {
    let refused = tmux_quote("a\nkill-server").expect_err("a line break");
    assert!(refused.message.contains("line break"));
}

#[test]
fn is_read_back_as_the_words_it_was_made_of() {
    let words = ["rename-session", "-t", "$1", "--", "a 'b' ; #{c}"];
    assert_eq!(
        tmux_words(&tmux_command(&words).expect("a line")),
        vec![words.map(str::to_owned).to_vec()]
    );
    let two = format!(
        "{} ; {}",
        tmux_command(&["a", ""]).expect("a line"),
        tmux_command(&["b", ";"]).expect("a line")
    );
    assert_eq!(
        tmux_words(&two),
        vec![
            vec!["a".to_owned(), String::new()],
            vec!["b".to_owned(), ";".to_owned()]
        ]
    );
}

// --- what a pane printed ---------------------------------------------------------

#[test]
fn comes_back_from_the_octal_a_notification_carries_it_in() {
    assert_eq!(
        unescape_output(br"a\033[1mb\134c\015\012"),
        b"a\x1b[1mb\\c\r\n"
    );
}

#[test]
fn keeps_bytes_that_were_never_escaped_such_as_the_pieces_of_a_letter() {
    let text = "café ☃".as_bytes();
    assert_eq!(unescape_output(text), text);
    assert_eq!(unescape_output(br"\9 \12"), br"\9 \12");
}

// --- a control client ------------------------------------------------------------

struct Recorder(Arc<Mutex<Vec<String>>>);

impl TmuxControlHandlers for Recorder {
    fn output(&self, pane: &str, data: Vec<u8>) {
        let text = serde_json::to_string(&String::from_utf8_lossy(&data)).expect("json");
        self.0
            .lock()
            .expect("events")
            .push(format!("output {pane} {text}"));
    }

    fn notification(&self, name: &str, rest: &str) {
        self.0
            .lock()
            .expect("events")
            .push(format!("{name} {rest}"));
    }

    fn closed(&self, exited: bool, reason: Option<&str>) {
        let told = format!("closed {exited} {}", reason.unwrap_or(""));
        self.0.lock().expect("events").push(told.trim().to_owned());
    }
}

struct Wire {
    control: TmuxControl,
    to_client: Option<DuplexStream>,
    sent: Arc<Mutex<String>>,
    events: Arc<Mutex<Vec<String>>>,
}

impl Wire {
    fn new() -> Self {
        let (to_client, reader) = tokio::io::duplex(64 * 1024);
        let (writer, mut from_client) = tokio::io::duplex(64 * 1024);
        let sent = Arc::new(Mutex::new(String::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&sent);
        tokio::spawn(async move {
            let mut buffer = vec![0u8; 4096];
            while let Ok(count) = from_client.read(&mut buffer).await {
                if count == 0 {
                    break;
                }
                heard
                    .lock()
                    .expect("sent")
                    .push_str(&String::from_utf8_lossy(&buffer[..count]));
            }
        });
        let control = TmuxControl::new(
            TmuxStream::new(reader, writer),
            Arc::new(Recorder(Arc::clone(&events))),
        );
        Self {
            control,
            to_client: Some(to_client),
            sent,
            events,
        }
    }

    async fn say(&mut self, text: &str) {
        let to_client = self.to_client.as_mut().expect("a stream to the client");
        to_client.write_all(text.as_bytes()).await.expect("written");
    }

    async fn greet(&mut self) {
        self.say("%begin 1 1 0\n%end 1 1 0\n").await;
        self.control.ready().await.expect("attached");
    }

    async fn asked(&self, line: &str) {
        let sent = Arc::clone(&self.sent);
        eventually(&format!("asked {line:?}"), move || {
            sent.lock().expect("sent").contains(line)
        })
        .await;
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().expect("events").clone()
    }

    async fn heard(&self, wanted: &[&str]) {
        let events = Arc::clone(&self.events);
        let wanted: Vec<String> = wanted.iter().map(|event| (*event).to_owned()).collect();
        eventually(&format!("heard {wanted:?}"), move || {
            *events.lock().expect("events") == wanted
        })
        .await;
    }
}

fn lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

#[tokio::test(start_paused = true)]
async fn is_ready_once_tmux_has_answered_the_command_it_was_started_with() {
    let mut wire = Wire::new();
    wire.greet().await;
    assert!(!wire.control.is_closed());
}

#[tokio::test(start_paused = true)]
async fn says_that_the_session_is_not_there_when_tmux_refuses_to_attach() {
    let mut wire = Wire::new();
    wire.say("%begin 1 1 0\ncan't find session: $9\n%error 1 1 0\n")
        .await;
    let refused = wire.control.ready().await.expect_err("refused");
    assert_eq!(refused.code, TmuxErrorCode::NotFound);
}

#[tokio::test(start_paused = true)]
async fn answers_a_command_with_the_lines_of_its_block() {
    let mut wire = Wire::new();
    wire.greet().await;
    let answer = wire.control.command("list-panes".to_owned());
    wire.asked("list-panes\n").await;
    wire.say("%begin 2 2 1\none\ntwo\n%end 2 2 1\n").await;
    assert_eq!(answer.await.expect("answered"), lines(&["one", "two"]));
}

#[tokio::test(start_paused = true)]
async fn takes_a_line_of_a_block_for_what_it_is_whatever_it_looks_like() {
    let mut wire = Wire::new();
    wire.greet().await;
    let answer = wire.control.command("capture-pane".to_owned());
    wire.asked("capture-pane\n").await;
    // A screen that shows a control client's own lines, and an end with other words than
    // the beginning.
    wire.say("%begin 5 7 1\n%output %1 x\n%end 9 9 1\n%exit\n%end 5 7 1\n")
        .await;
    assert_eq!(
        answer.await.expect("answered"),
        lines(&["%output %1 x", "%end 9 9 1", "%exit"])
    );
    assert!(wire.events().is_empty());
    assert!(!wire.control.is_closed());
}

#[tokio::test(start_paused = true)]
async fn passes_on_what_panes_print_between_blocks_also_when_a_line_arrives_in_pieces() {
    let mut wire = Wire::new();
    wire.greet().await;
    wire.say("%output %3 he").await;
    wire.say("llo\\015\\012\n%extended-output %4 120 : late\n")
        .await;
    wire.heard(&[r#"output %3 "hello\r\n""#, r#"output %4 "late""#])
        .await;
}

#[tokio::test(start_paused = true)]
async fn runs_several_commands_as_one_line_and_tells_of_the_last_answer_before_what_follows_it() {
    let mut wire = Wire::new();
    wire.greet().await;
    let events = Arc::clone(&wire.events);
    let answers = wire.control.commands(
        lines(&["a", "b"]),
        Some(Box::new(move |blocks| {
            let told = serde_json::to_string(blocks).expect("json");
            events
                .lock()
                .expect("events")
                .push(format!("answered {told}"));
        })),
    );
    wire.asked("a ; b\n").await;
    wire.say(
        "%begin 2 2 1\nfirst\n%end 2 2 1\n%begin 2 3 1\nsecond\n%end 2 3 1\n%output %1 after\n",
    )
    .await;
    assert_eq!(
        answers.await.expect("answered"),
        vec![lines(&["first"]), lines(&["second"])]
    );
    wire.heard(&[r#"answered [["first"],["second"]]"#, r#"output %1 "after""#])
        .await;
}

#[tokio::test(start_paused = true)]
async fn answers_commands_in_the_order_they_were_sent() {
    let mut wire = Wire::new();
    wire.greet().await;
    let first = wire.control.command("one".to_owned());
    let second = wire.control.command("two".to_owned());
    wire.asked("two\n").await;
    wire.say("%begin 2 2 1\n1\n%end 2 2 1\n%begin 2 3 1\n2\n%end 2 3 1\n")
        .await;
    assert_eq!(first.await.expect("answered"), lines(&["1"]));
    assert_eq!(second.await.expect("answered"), lines(&["2"]));
}

#[tokio::test(start_paused = true)]
async fn fails_a_command_tmux_refuses_and_knows_when_what_it_named_is_gone() {
    let mut wire = Wire::new();
    wire.greet().await;
    let refused = wire.control.command("resize-pane".to_owned());
    wire.asked("resize-pane\n").await;
    wire.say("%begin 2 2 1\nsize too small\n%error 2 2 1\n")
        .await;
    let refused = refused.await.expect_err("refused");
    assert_eq!(refused.code, TmuxErrorCode::Command);
    assert!(refused.message.contains("size too small"));
    let gone = wire.control.command("send-keys".to_owned());
    wire.asked("send-keys\n").await;
    wire.say("%begin 2 3 1\ncan't find pane: %9\n%error 2 3 1\n")
        .await;
    assert_eq!(gone.await.expect_err("gone").code, TmuxErrorCode::NotFound);
}

#[tokio::test(start_paused = true)]
async fn does_not_take_a_block_for_another_client_s_command_as_its_own_answer() {
    let mut wire = Wire::new();
    wire.greet().await;
    let answer = wire.control.command("list-panes".to_owned());
    wire.asked("list-panes\n").await;
    wire.say("%begin 2 2 0\nsomebody else\n%end 2 2 0\n%begin 2 3 1\nmine\n%end 2 3 1\n")
        .await;
    assert_eq!(answer.await.expect("answered"), lines(&["mine"]));
}

#[tokio::test(start_paused = true)]
async fn passes_on_what_else_tmux_tells_of_by_name() {
    let mut wire = Wire::new();
    wire.greet().await;
    wire.say("%session-renamed $1 deploys\n%window-add @4\n")
        .await;
    wire.heard(&["session-renamed $1 deploys", "window-add @4"])
        .await;
}

#[tokio::test(start_paused = true)]
async fn ends_when_tmux_ends_it_with_the_reason_and_fails_what_was_still_asked() {
    let mut wire = Wire::new();
    wire.greet().await;
    let waiting = wire.control.command("list-panes".to_owned());
    wire.asked("list-panes\n").await;
    wire.say("%exit server exited\n").await;
    assert_eq!(
        waiting.await.expect_err("ended").code,
        TmuxErrorCode::Connection
    );
    assert_eq!(wire.events(), lines(&["closed true server exited"]));
    assert!(wire.control.is_closed());
    let late = wire.control.command("list-panes".to_owned()).await;
    assert_eq!(late.expect_err("ended").code, TmuxErrorCode::Connection);
}

#[tokio::test(start_paused = true)]
async fn says_that_the_stream_broke_off_when_nothing_was_said() {
    let mut wire = Wire::new();
    wire.greet().await;
    drop(wire.to_client.take());
    wire.heard(&["closed false"]).await;
}

#[tokio::test(start_paused = true)]
async fn detaches_with_an_empty_line_which_leaves_the_session_running() {
    let mut wire = Wire::new();
    wire.greet().await;
    wire.control.close();
    let sent = Arc::clone(&wire.sent);
    eventually("an empty line", move || *sent.lock().expect("sent") == "\n").await;
    assert_eq!(wire.events(), lines(&["closed false"]));
}

#[tokio::test(start_paused = true)]
async fn holds_back_what_panes_print_while_it_is_paused() {
    // Not in the TypeScript, where the stream itself is paused: here the reading is.
    let mut wire = Wire::new();
    wire.greet().await;
    wire.control.pause();
    wire.control.pause();
    wire.say("%output %1 held\n").await;
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(wire.events().is_empty());
    wire.control.resume();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(wire.events().is_empty());
    wire.control.resume();
    wire.heard(&[r#"output %1 "held""#]).await;
}

// --- a window's layout -----------------------------------------------------------

#[test]
fn is_read_in_the_form_tmux_has_always_written() {
    assert_eq!(
        parse_tmux_layout("c1a2,80x24,0,0,3"),
        Some(TmuxLayout::pane(80, 24, "%3"))
    );
    assert_eq!(
        parse_tmux_layout("eb8b,100x30,0,0{50x30,0,0,0,49x30,51,0[49x15,51,0,1,49x14,51,16,2]}"),
        Some(TmuxLayout::split(
            100,
            30,
            TmuxSplit::Row,
            vec![
                TmuxLayout::pane(50, 30, "%0"),
                TmuxLayout::split(
                    49,
                    30,
                    TmuxSplit::Column,
                    vec![
                        TmuxLayout::pane(49, 15, "%1"),
                        TmuxLayout::pane(49, 14, "%2")
                    ]
                ),
            ]
        ))
    );
}

fn pane(pane: &str, cols: u32, rows: u32) -> LayoutPane {
    LayoutPane {
        pane: pane.to_owned(),
        cols,
        rows,
    }
}

#[test]
fn is_read_in_the_form_tmux_writes_since_3_8() {
    let text = serde_json::json!({
        "V": 2,
        "L": { "t": "h", "w": 100, "h": 30, "c": [
            { "t": "p", "w": 50, "h": 30, "I": "%0" },
            { "t": "p", "w": 49, "h": 30, "I": "%2" }
        ] },
    })
    .to_string();
    assert_eq!(
        layout_panes(parse_tmux_layout(&text).as_ref()),
        vec![pane("%0", 50, 30), pane("%2", 49, 30)]
    );
}

#[test]
fn is_nothing_when_the_text_is_no_layout() {
    for text in [
        "",
        "abc",
        "c1a2,80x24,0,0,3junk",
        "c1a2,80x24,0,0{",
        r#"{"V":2}"#,
        "{not json",
    ] {
        assert_eq!(parse_tmux_layout(text), None, "{text}");
    }
    assert!(layout_panes(None).is_empty());
}

fn terminal(own: &str) -> SessionLayout {
    SessionLayout::Terminal { terminal: id(own) }
}

#[test]
fn becomes_splits_in_two_a_row_of_three_being_the_first_beside_the_other_two() {
    let three = parse_tmux_layout("a,100x30,0,0{33x30,0,0,0,33x30,34,0,1,32x30,68,0,2}");
    assert_eq!(
        to_session_layout(three.as_ref(), &id),
        Some(SessionLayout::Split {
            direction: LayoutDirection::Horizontal,
            ratio: 33.0 / 99.0,
            first: Box::new(terminal("%0")),
            second: Box::new(SessionLayout::Split {
                direction: LayoutDirection::Horizontal,
                ratio: 33.0 / 65.0,
                first: Box::new(terminal("%1")),
                second: Box::new(terminal("%2")),
            }),
        })
    );
    let stacked = parse_tmux_layout("a,80x24,0,0[80x12,0,0,4,80x11,0,13,5]");
    let Some(SessionLayout::Split {
        direction,
        first,
        second,
        ..
    }) = to_session_layout(stacked.as_ref(), &id)
    else {
        panic!("a split");
    };
    assert_eq!(direction, LayoutDirection::Vertical);
    assert_eq!((*first, *second), (terminal("%4"), terminal("%5")));
    assert_eq!(
        to_session_layout(parse_tmux_layout("a,80x24,0,0,7").as_ref(), &id),
        Some(terminal("%7"))
    );
}

/// The fitted window, and its panes in the order of their names.
fn fit(layout: &str, wanted: &[(&str, u32, u32)]) -> (String, Vec<(String, String)>) {
    let wanted: HashMap<String, Cells> = wanted
        .iter()
        .map(|(pane, cols, rows)| {
            (
                (*pane).to_owned(),
                Cells {
                    cols: *cols,
                    rows: *rows,
                },
            )
        })
        .collect();
    let fitted = fit_layout(&parse_tmux_layout(layout).expect("a layout"), &wanted);
    let mut panes: Vec<(String, String)> = fitted
        .panes
        .iter()
        .map(|(pane, size)| (pane.clone(), format!("{}x{}", size.cols, size.rows)))
        .collect();
    panes.sort();
    (format!("{}x{}", fitted.cols, fitted.rows), panes)
}

fn fitted(window: &str, panes: &[(&str, &str)]) -> (String, Vec<(String, String)>) {
    (
        window.to_owned(),
        panes
            .iter()
            .map(|(pane, size)| ((*pane).to_owned(), (*size).to_owned()))
            .collect(),
    )
}

#[test]
fn fits_the_panes_of_a_window_to_the_tabs_that_show_them() {
    assert_eq!(
        fit("a,80x24,0,0,0", &[("%0", 90, 25)]),
        fitted("90x25", &[("%0", "90x25")])
    );
    let row = "a,100x30,0,0{50x30,0,0,0,49x30,51,0,2}";
    // Nobody asked: as it is.
    assert_eq!(
        fit(row, &[]),
        fitted("100x30", &[("%0", "50x30"), ("%2", "49x30")])
    );
    // One pane asked: its width beside its neighbour's, and its height for both.
    assert_eq!(
        fit(row, &[("%0", 60, 20)]),
        fitted("110x20", &[("%0", "60x20"), ("%2", "49x20")])
    );
    // Both asked: side by side, and no taller than the one with the least room.
    assert_eq!(
        fit(row, &[("%0", 60, 20), ("%2", 40, 28)]),
        fitted("101x20", &[("%0", "60x20"), ("%2", "40x20")])
    );
    // A pane beside two that are stacked: each of those has a tab strip of its own, so
    // together they have fewer lines than their neighbour, which leaves the rest empty.
    let nested = "a,135x43,0,0{67x43,0,0,0,67x43,68,0[67x21,68,0,1,67x21,68,22,2]}";
    assert_eq!(
        fit(nested, &[("%0", 67, 43), ("%1", 67, 20), ("%2", 67, 19)]),
        fitted(
            "135x40",
            &[("%0", "67x40"), ("%1", "67x20"), ("%2", "67x19")]
        )
    );
    // Stacked panes that have to give way share what there is the way they asked for it.
    assert_eq!(
        fit(nested, &[("%0", 67, 20), ("%1", 60, 30), ("%2", 60, 9)]),
        fitted(
            "128x20",
            &[("%0", "67x20"), ("%1", "60x15"), ("%2", "60x4")]
        )
    );
    // However little there is, every pane has a cell.
    let (_, little) = fit(nested, &[("%0", 67, 2), ("%1", 60, 30), ("%2", 60, 9)]);
    assert_eq!(
        little[1..],
        [
            ("%1".to_owned(), "60x1".to_owned()),
            ("%2".to_owned(), "60x1".to_owned())
        ]
    );
}

// --- reading what a host's tmux keeps ------------------------------------------------

fn ran(stdout: &str, exit_code: i32, stderr: &str) -> ProbeResult {
    ProbeResult::ran(stdout, exit_code, stderr)
}

fn said(text: &str, version: Option<(u32, u32)>) -> SaidVersion {
    SaidVersion {
        text: Some(text.to_owned()),
        version: version.map(|(major, minor)| TmuxVersion { major, minor }),
    }
}

#[test]
fn reads_the_version_tmux_names_where_it_names_a_number() {
    assert_eq!(
        parse_tmux_version(Some("tmux 3.4\n")),
        said("3.4", Some((3, 4)))
    );
    assert_eq!(
        parse_tmux_version(Some("tmux 3.3a")),
        said("3.3a", Some((3, 3)))
    );
    assert_eq!(
        parse_tmux_version(Some("tmux next-3.5")),
        said("next-3.5", Some((3, 5)))
    );
    assert_eq!(
        parse_tmux_version(Some("tmux master")),
        said("master", None)
    );
    assert_eq!(parse_tmux_version(None), SaidVersion::default());
    let version = |major, minor| Some(TmuxVersion { major, minor });
    assert!(tmux_at_least(version(3, 2), 3, 2));
    assert!(!tmux_at_least(version(3, 1), 3, 2));
    assert!(tmux_at_least(version(4, 0), 3, 5));
    // A build that names no number is one from the sources.
    assert!(tmux_at_least(None, 3, 5));
}

#[test]
fn names_what_tmux_numbers_after_the_server_that_numbered_it() {
    assert_eq!(tmux_id(STAMP, "$3"), "1796800000$3");
    let parts = |id: &str| split_tmux_id(id).map(|parts| (parts.stamp, parts.own));
    assert_eq!(
        parts("1796800000%12"),
        Some((STAMP.to_owned(), "%12".to_owned()))
    );
    assert_eq!(
        parts("1796800000@4"),
        Some((STAMP.to_owned(), "@4".to_owned()))
    );
    for other in [
        "session:abc",
        "$3",
        "1796800000",
        "1796800000$",
        "1796800000$3;kill-server",
    ] {
        assert_eq!(split_tmux_id(other), None, "{other}");
    }
}

fn listed_by(tmux: &FakeTmux) -> String {
    tmux.command(&["list-panes", "-a", "-F", &TMUX_LIST_FORMAT])
        .expect("a list")
        .join("\n")
}

#[test]
fn lists_sessions_their_windows_and_the_panes_in_them() {
    let tmux = FakeTmux::new();
    let work = tmux.add_session(
        "work",
        vec![
            vec![
                FakePane::new()
                    .command("vim")
                    .title("notes.md")
                    .cwd("/srv/app"),
                FakePane::new().command("bash").state("blocked"),
            ],
            vec![
                FakePane::new().command("htop").dead(),
                FakePane::new().command("bash"),
            ],
        ],
    );
    tmux.with(|state| {
        let session = state.session(&work);
        session.windows[1].name = "monitor".to_owned();
        session.windows[1].named = Some(true);
        session.start_key = Some("tab-7".to_owned());
    });
    tmux.add_plain_session("logs");
    let (stamp, sessions) = parse_tmux_list(&listed_by(&tmux));
    assert_eq!(stamp.as_deref(), Some(STAMP));
    let named: Vec<_> = sessions
        .iter()
        .map(|listed| {
            (
                listed.session.id.clone(),
                listed.session.label.clone(),
                listed.session.server,
            )
        })
        .collect();
    assert_eq!(
        named,
        vec![
            (id("$0"), "work".to_owned(), Some(SessionServer::Tmux)),
            (id("$1"), "logs".to_owned(), Some(SessionServer::Tmux)),
        ]
    );
    let (first, second) = (
        &sessions[0].session.windows[0],
        &sessions[0].session.windows[1],
    );
    assert_eq!(sessions[0].start_key.as_deref(), Some("tab-7"));
    assert_eq!(sessions[0].session.active_window, Some(id("@0")));
    assert_eq!(
        (
            first.id.clone(),
            first.label.as_str(),
            first.focused.clone()
        ),
        (id("@0"), "bash", Some(id("%0")))
    );
    let Some(SessionLayout::Split {
        direction,
        first: left,
        second: right,
        ..
    }) = &first.layout
    else {
        panic!("a split");
    };
    assert_eq!(*direction, LayoutDirection::Horizontal);
    assert_eq!((&**left, &**right), (&terminal("%0"), &terminal("%1")));
    assert_eq!(first.named, None);
    let plain = |own: &str, label: &str, cwd: &str| TmuxPane {
        id: id(own),
        label: label.to_owned(),
        named: None,
        title: None,
        titled: None,
        process: Some(label.to_owned()),
        cwd: Some(cwd.to_owned()),
        columns: Some(80),
        rows: Some(24),
        status: None,
    };
    assert_eq!(
        first.terminals,
        vec![
            TmuxPane {
                title: Some("notes.md".to_owned()),
                ..plain("%0", "vim", "/srv/app")
            },
            // A pane is titled after its host until a program says otherwise.
            TmuxPane {
                status: Some(ProgramStatus {
                    state: "blocked".to_owned(),
                    kind: None,
                    app: None,
                    title: None,
                    message: None,
                    progress: None,
                }),
                ..plain("%1", "bash", "/home/alice")
            },
        ]
    );
    // A pane kept after its program ended is nothing to attach to, and has no place in the
    // layout.
    assert_eq!(
        (second.id.clone(), second.label.as_str(), second.named),
        (id("@1"), "monitor", Some(true))
    );
    assert_eq!(second.layout, Some(terminal("%3")));
    let panes: Vec<&str> = second
        .terminals
        .iter()
        .map(|pane| pane.id.as_str())
        .collect();
    assert_eq!(panes, vec![id("%3")]);
}

#[test]
fn skips_lines_that_are_not_the_list_s() {
    assert_eq!(
        parse_tmux_list("warning: something\n\nnot\ta\tlist\n"),
        (None, Vec::new())
    );
}

#[test]
fn knows_a_host_without_tmux_one_that_keeps_nothing_and_one_that_could_not_be_read() {
    assert_eq!(parse_tmux_listing(None, None), TmuxListing::default());
    assert_eq!(
        parse_tmux_listing(Some(&ProbeResult::Missing), Some(&ProbeResult::Missing)),
        TmuxListing::default()
    );
    assert!(!TmuxListing::default().installed);
    let version = ran("tmux 3.4", 0, "");
    assert_eq!(
        parse_tmux_listing(
            Some(&version),
            Some(&ran("", 1, "no server running on /tmp/tmux-1000/default"))
        ),
        TmuxListing {
            installed: true,
            version_text: Some("3.4".to_owned()),
            version: Some(TmuxVersion { major: 3, minor: 4 }),
            ..TmuxListing::default()
        }
    );
    let unreachable = parse_tmux_listing(
        Some(&version),
        Some(&ran(
            "",
            1,
            "error connecting to /tmp/tmux-1000/default (No such file or directory)",
        )),
    );
    assert!(unreachable.installed && unreachable.sessions.is_empty());
    assert_eq!(unreachable.problem, None);
    let denied = parse_tmux_listing(Some(&version), Some(&ran("", 1, "permission denied")));
    assert!(
        denied
            .problem
            .expect("a problem")
            .contains("permission denied")
    );
}

#[test]
fn says_which_tmux_is_too_old_to_attach_to() {
    let listing = |version: Option<(u32, u32)>, text: &str| TmuxListing {
        version: version.map(|(major, minor)| TmuxVersion { major, minor }),
        version_text: Some(text.to_owned()),
        ..TmuxListing::default()
    };
    assert_eq!(
        tmux_unsupported(&listing(Some((3, 1)), "3.1c")).as_deref(),
        Some("tmux 3.1c is older than Muxus attaches to; it needs tmux 3.2 or newer.")
    );
    assert_eq!(tmux_unsupported(&listing(Some((3, 2)), "3.2a")), None);
    assert_eq!(tmux_unsupported(&listing(None, "master")), None);
    // A tmux that says nothing of itself is named without a gap.
    let unnamed = TmuxListing {
        version: Some(TmuxVersion { major: 2, minor: 9 }),
        ..TmuxListing::default()
    };
    assert_eq!(
        tmux_unsupported(&unnamed).as_deref(),
        Some("tmux is older than Muxus attaches to; it needs tmux 3.2 or newer.")
    );
}

#[tokio::test(start_paused = true)]
async fn tells_the_lists_what_it_found_without_what_only_the_server_needs() {
    let tmux = FakeTmux::new();
    let work = tmux.add_plain_session("work");
    tmux.with(|state| state.session(&work).start_key = Some("tab-1".to_owned()));
    let run = tmux.run();
    let reading = tmux_reading(&read_tmux(&run).await.expect("read"));
    let environment = reading.environment.expect("a tmux");
    assert_eq!(environment.version.as_deref(), Some("3.4"));
    assert_eq!(environment.sessions.len(), 1);
    assert_eq!(environment.sessions[0].label, "work");
    assert_eq!(environment.sessions[0].server, Some(SessionServer::Tmux));
    assert_eq!(environment.unsupported, None);
    // What the lists are sent names no tab a session was started for.
    let sent = serde_json::to_value(&environment).expect("json");
    assert!(sent["sessions"][0].get("startKey").is_none());
    assert!(sent.get("unsupported").is_none());

    tmux.with(|state| state.version = "tmux 2.9".to_owned());
    let old = tmux_reading(&read_tmux(&run).await.expect("read"));
    let unsupported = old.environment.and_then(|tmux| tmux.unsupported);
    assert!(unsupported.expect("too old").contains("needs tmux 3.2"));
    tmux.with(|state| state.installed = false);
    let none = tmux_reading(&read_tmux(&run).await.expect("read"));
    assert_eq!(none, Default::default());
}

// --- acting on a host's tmux -----------------------------------------------------------

fn made(session: &str, block: &str, name: Option<&str>) -> TmuxActionResponse {
    TmuxActionResponse::done(Some(TmuxMade {
        session: id(session),
        block: Some(id(block)),
        name: name.map(str::to_owned),
    }))
}

fn sessions(state: &FakeState) -> usize {
    state.sessions.len()
}

#[tokio::test(start_paused = true)]
async fn starts_a_session_and_says_where_it_is() {
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let named = TmuxAction::NewSession {
        name: Some("deploys".to_owned()),
    };
    assert_eq!(
        run_tmux_action(&run, &named, None).await,
        made("$0", "%0", Some("deploys"))
    );
    assert!(has_all(
        &tmux.last_ran(),
        &["new-session", "-d", "-P", "-s", "deploys"]
    ));
    // Unnamed, tmux numbers it.
    let unnamed = run_tmux_action(&run, &TmuxAction::NewSession { name: None }, None).await;
    assert_eq!(unnamed, made("$1", "%1", Some("1")));
    assert!(!tmux.last_ran().contains(&"-s".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn tells_every_shell_it_starts_that_24_bit_color_is_drawn() {
    // A pane has tmux's TERM, and the environment of a server started from anywhere:
    // nothing there says that the tab draws every color. One variable says it to programs
    // at large, one to a program that does not take the first one's word inside tmux.
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let color = [
        "-e",
        "COLORTERM=truecolor",
        "-e",
        "CLAUDE_CODE_TMUX_TRUECOLOR=1",
    ];
    let started = TmuxAction::NewSession {
        name: Some("work".to_owned()),
    };
    let started = run_tmux_action(&run, &started, None).await;
    assert!(has_all(&tmux.last_ran(), &color));
    let session = started.made.expect("a session").session;

    let window = TmuxAction::NewWindow {
        session: session.clone(),
    };
    run_tmux_action(&run, &window, None).await;
    assert!(has_all(&tmux.last_ran(), &["new-window"]) && has_all(&tmux.last_ran(), &color));
    let split = TmuxAction::Split {
        session,
        block: id("%0"),
        direction: SplitSide::Down,
    };
    run_tmux_action(&run, &split, None).await;
    assert!(has_all(&tmux.last_ran(), &["split-window"]) && has_all(&tmux.last_ran(), &color));
}

#[tokio::test(start_paused = true)]
async fn does_not_pass_the_color_on_to_a_tmux_too_old_to_take_it() {
    // Before 3.2 new-session knows no -e, and would start nothing.
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let old = Some(TmuxVersion { major: 3, minor: 1 });
    let started = run_tmux_action(&run, &TmuxAction::NewSession { name: None }, old).await;
    assert!(started.ok);
    assert!(!tmux.last_ran().contains(&"-e".to_owned()));
    let window = TmuxAction::NewWindow {
        session: started.made.expect("a session").session,
    };
    run_tmux_action(&run, &window, old).await;
    assert!(!tmux.last_ran().contains(&"-e".to_owned()));
}

#[tokio::test(start_paused = true)]
async fn passes_on_what_tmux_says_when_it_refuses() {
    let tmux = FakeTmux::new();
    tmux.add_plain_session("deploys");
    let again = TmuxAction::NewSession {
        name: Some("deploys".to_owned()),
    };
    assert_eq!(
        run_tmux_action(&tmux.run(), &again, None).await,
        TmuxActionResponse::failed("duplicate session: deploys")
    );
}

#[tokio::test(start_paused = true)]
async fn opens_a_window_without_moving_the_other_clients_of_the_session() {
    let tmux = FakeTmux::new();
    let session = tmux.add_plain_session("work");
    let window = TmuxAction::NewWindow {
        session: id(&session),
    };
    assert_eq!(
        run_tmux_action(&tmux.run(), &window, None).await,
        made("$0", "%1", None)
    );
    assert!(has_all(
        &tmux.last_ran(),
        &["new-window", "-d", "-t", "$0:"]
    ));
    assert_eq!(tmux.with(|state| state.session(&session).windows.len()), 2);
}

#[tokio::test(start_paused = true)]
async fn splits_a_pane_in_two_on_the_side_that_was_asked_for() {
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let session = tmux.add_plain_session("work");
    let split = |session: &str, block: &str, direction: SplitSide| TmuxAction::Split {
        session: id(session),
        block: id(block),
        direction,
    };
    assert_eq!(
        run_tmux_action(&run, &split(&session, "%0", SplitSide::Right), None).await,
        made("$0", "%1", None)
    );
    // The pane other clients type into stays the one they chose.
    assert!(has_all(
        &tmux.last_ran(),
        &["split-window", "-d", "-P", "-h", "-t", "%0"]
    ));
    assert!(!tmux.last_ran().contains(&"-b".to_owned()));
    assert_eq!(
        run_tmux_action(&run, &split(&session, "%0", SplitSide::Left), None).await,
        made("$0", "%2", None)
    );
    assert!(has_all(&tmux.last_ran(), &["-h", "-b"]));
    let panes: Vec<String> = tmux.with(|state| {
        state.session(&session).windows[0]
            .panes
            .iter()
            .map(|pane| pane.id.clone())
            .collect()
    });
    assert_eq!(panes, ["%2", "%0", "%1"]);
    // tmux keeps the split: the next reading has the window divided that way.
    let (_, listed) = parse_tmux_list(&listed_by(&tmux));
    assert_eq!(
        listed[0].session.windows[0]
            .layout
            .as_ref()
            .map(SessionLayout::terminals),
        Some(vec![
            id("%2").as_str(),
            id("%0").as_str(),
            id("%1").as_str()
        ])
    );
    let Some(SessionLayout::Split {
        direction, second, ..
    }) = &listed[0].session.windows[0].layout
    else {
        panic!("a split");
    };
    assert_eq!(*direction, LayoutDirection::Horizontal);
    assert!(matches!(
        &**second,
        SessionLayout::Split {
            direction: LayoutDirection::Horizontal,
            ..
        }
    ));

    let stacked = tmux.add_plain_session("logs");
    assert_eq!(
        run_tmux_action(&run, &split(&stacked, "%3", SplitSide::Down), None).await,
        made("$1", "%4", None)
    );
    assert!(tmux.last_ran().contains(&"-v".to_owned()));
    let layout = tmux.with(|state| FakeState::layout(&state.session(&stacked).windows[0]));
    let parsed = parse_tmux_layout(&layout).expect("a layout");
    let panes: Vec<String> = layout_panes(Some(&parsed))
        .into_iter()
        .map(|pane| pane.pane)
        .collect();
    assert_eq!(panes, ["%3", "%4"]);
    assert!(matches!(
        parsed.content,
        crate::layout::TmuxLayoutContent::Split {
            split: TmuxSplit::Column,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn says_so_when_a_pane_is_too_small_to_split_or_is_not_the_session_s() {
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let session = tmux.add_session("work", vec![vec![FakePane::new().cols(2)]]);
    let split = |block: String| TmuxAction::Split {
        session: id(&session),
        block,
        direction: SplitSide::Right,
    };
    assert_eq!(
        run_tmux_action(&run, &split(id("%0")), None).await,
        TmuxActionResponse::failed("no space for new pane")
    );
    assert_eq!(
        run_tmux_action(&run, &split(id("%9")), None).await,
        TmuxActionResponse::failed("can't find pane: %9")
    );
    let other = run_tmux_action(&run, &split("1796700000%0".to_owned()), None).await;
    assert!(!other.ok && other.output.contains("restarted since it was listed"));
    assert_eq!(
        run_tmux_action(&run, &split(id("@0")), None).await,
        TmuxActionResponse::failed("Not a tmux pane.")
    );
    assert_eq!(
        tmux.with(|state| state.session(&session).windows[0].panes.len()),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn renames_closes_and_ends() {
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let own = tmux.add_session("work", vec![vec![FakePane::new()], vec![FakePane::new()]]);
    let session = id(&own);
    let done = TmuxActionResponse::done(None);
    let renamed = TmuxAction::RenameSession {
        session: session.clone(),
        name: "ops; #{x}".to_owned(),
    };
    assert_eq!(run_tmux_action(&run, &renamed, None).await, done);
    assert_eq!(
        tmux.with(|state| state.session(&own).name.clone()),
        "ops; #{x}"
    );
    let window = |name: &str| TmuxAction::RenameWindow {
        session: session.clone(),
        window: id("@1"),
        name: name.to_owned(),
    };
    assert_eq!(run_tmux_action(&run, &window("monitor"), None).await, done);
    let second = tmux.with(|state| state.session(&own).windows[1].clone());
    assert_eq!(
        (second.name.as_str(), second.named),
        ("monitor", Some(true))
    );
    // Without a name the window is tmux's to name after its program again.
    assert_eq!(run_tmux_action(&run, &window(""), None).await, done);
    assert_eq!(
        tmux.with(|state| state.session(&own).windows[1].named),
        Some(false)
    );
    let close = TmuxAction::CloseTerminal {
        session: session.clone(),
        block: id("%1"),
    };
    assert_eq!(run_tmux_action(&run, &close, None).await, done);
    let windows: Vec<String> = tmux.with(|state| {
        state
            .session(&own)
            .windows
            .iter()
            .map(|window| window.id.clone())
            .collect()
    });
    assert_eq!(windows, ["@0"]);
    let missing = TmuxAction::CloseWindow {
        session: session.clone(),
        window: id("@9"),
    };
    assert_eq!(
        run_tmux_action(&run, &missing, None).await,
        TmuxActionResponse::failed("can't find window: @9")
    );
    let end = TmuxAction::EndSession { session };
    assert_eq!(run_tmux_action(&run, &end, None).await, done);
    assert_eq!(tmux.with(|state| sessions(state)), 0);
}

#[tokio::test(start_paused = true)]
async fn touches_nothing_when_tmux_was_restarted_since_the_session_was_listed() {
    let tmux = FakeTmux::new();
    let run = tmux.run();
    let session = tmux.add_plain_session("work");
    let listed = id(&session);
    // The server numbers from zero again: $0 is another session now.
    tmux.with(|state| state.stamp = "1796899999".to_owned());
    let before = tmux.with(|state| state.ran.len());
    let ended = run_tmux_action(&run, &TmuxAction::EndSession { session: listed }, None).await;
    assert!(!ended.ok && ended.output.contains("restarted since it was listed"));
    assert_eq!(tmux.with(|state| sessions(state)), 1);
    assert_eq!(tmux.with(|state| state.ran.len()), before);
    // An id that is not of the session's server is not acted on at all.
    let other = TmuxAction::CloseTerminal {
        session: "1796899999$0".to_owned(),
        block: id("%0"),
    };
    assert!(!run_tmux_action(&run, &other, None).await.ok);
    assert_eq!(
        tmux.with(|state| state.sessions[0].windows[0].panes.len()),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn says_that_a_host_has_no_tmux() {
    let tmux = FakeTmux::new();
    tmux.with(|state| state.installed = false);
    assert_eq!(
        run_tmux_action(&tmux.run(), &TmuxAction::NewSession { name: None }, None).await,
        TmuxActionResponse::failed("tmux is not installed on this host.")
    );
}
