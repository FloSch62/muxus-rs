//! Port of `tests/unit/server/rex-terminal.test.ts`.
//!
//! Upstream's terminal calls listeners and is written to, drained, paused and resized by
//! calls; this one is a pair of channels. A [`Tab`] reads the events the way a window does
//! and keeps what it read, so a case can ask for the text so far as upstream's cases do. The
//! end of the events is upstream's close listener, `until_written` its `drain`, and a window
//! that does not read its pause.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures_util::FutureExt;
use futures_util::future::join_all;
use muxus_core::stream::{
    BreakOutcome, TerminalSize, TransportChannels, TransportEvent, TransportInput,
};
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{client, eventually, eventually_within, wait};
use crate::protocol::{RexError, RexView};
use crate::terminal::{
    RexColors, RexTerminal, RexTerminalNotice, TerminalEndReason, TerminalEnding,
};
use crate::terminal_attach::{
    RexAttachError, RexGone, RexGoneWhat, RexTerminalOptions, focused_terminal,
};
use crate::testing::{FakeBlock, FakeCall, FakeRex, FakeSession, FakeWindow};

const RESET: &str = "\x1bc";

/// A terminal a case attached, read the way a window reads it.
struct Tab {
    terminal: RexTerminal,
    channels: TransportChannels,
    output: Arc<Mutex<Vec<u8>>>,
    ended: Arc<AtomicBool>,
    paused: watch::Sender<bool>,
    /// How many pieces of input the case has typed.
    typed: Cell<u64>,
}

impl Tab {
    fn new(terminal: RexTerminal) -> Tab {
        let channels = terminal.channels();
        let output = Arc::new(Mutex::new(Vec::new()));
        let ended = Arc::new(AtomicBool::new(false));
        // What the attach drew is there when it returns.
        while let Ok(event) = channels.events.try_recv() {
            if let TransportEvent::Data(data) = event {
                output.lock().unwrap().extend_from_slice(&data);
            }
        }
        let (paused, mut pausing) = watch::channel(false);
        let (events, read, over) = (channels.events.clone(), output.clone(), ended.clone());
        tokio::spawn(async move {
            loop {
                if pausing.wait_for(|paused| !*paused).await.is_err() {
                    return;
                }
                tokio::select! {
                    changed = pausing.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    event = events.recv() => match event {
                        Ok(TransportEvent::Data(data)) => read.lock().unwrap().extend_from_slice(&data),
                        Ok(_) => {}
                        Err(_) => break,
                    },
                }
            }
            over.store(true, Ordering::SeqCst);
        });
        Tab {
            terminal,
            channels,
            output,
            ended,
            paused,
            typed: Cell::new(0),
        }
    }

    /// What the terminal has drawn so far.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
    }

    /// Forget what was drawn so far.
    fn clear(&self) {
        self.output.lock().unwrap().clear();
    }

    /// The events are over, and the window has read to their end.
    fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    async fn until_ended(&self) {
        eventually("the terminal ends", || self.ended()).await;
    }

    fn write(&self, data: &[u8]) {
        if self
            .channels
            .input
            .try_send(TransportInput::Data(data.to_vec()))
            .is_ok()
        {
            self.typed.set(self.typed.get() + 1);
        }
    }

    /// Wait until everything typed has gone to the server.
    async fn drain(&self) {
        let written = self.channels.feedback.until_written(self.typed.get());
        tokio::time::timeout(Duration::from_secs(10), written)
            .await
            .expect("what was typed goes out");
    }

    fn resize(&self, cols: u16, rows: u16) {
        let _ = self
            .channels
            .input
            .try_send(TransportInput::Resize(TerminalSize {
                cols,
                rows,
                ..TerminalSize::default()
            }));
    }

    /// The window stops reading, or reads again.
    fn pause(&self, paused: bool) {
        self.paused.send_replace(paused);
    }
}

/// What a terminal's server said meanwhile, as it arrives.
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Vec<RexTerminalNotice>>>);

impl Heard {
    fn all(&self) -> Vec<RexTerminalNotice> {
        self.0.lock().unwrap().clone()
    }

    fn len(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    async fn until(&self, count: usize) {
        eventually("the notice arrives", || self.len() == count).await;
    }
}

/// Listen to what the server says of the terminal's session (`terminal.onNotice`).
fn heard(tab: &Tab) -> Heard {
    let notices = tab
        .terminal
        .take_notices()
        .expect("the notices are handed out once");
    let heard = Heard::default();
    let list = heard.clone();
    tokio::spawn(async move {
        while let Ok(notice) = notices.recv().await {
            list.0.lock().unwrap().push(notice);
        }
    });
    heard
}

/// What a tab asks for: the terminal `block` of `session`, a hundred columns by thirty rows.
fn ask(rex: &FakeRex, session: Option<&str>, block: Option<&str>) -> RexTerminalOptions {
    RexTerminalOptions {
        dial: rex.dial(),
        client: client(),
        session_id: session.map(str::to_string),
        session_name: None,
        start_key: None,
        block_id: block.map(str::to_string),
        create: true,
        cols: 100,
        rows: 30,
        exclusive: None,
    }
}

async fn open(options: RexTerminalOptions) -> Result<Tab, RexAttachError> {
    RexTerminal::attach(options).await.map(Tab::new)
}

/// A terminal attached to `block`, with what it has drawn so far.
async fn attach(rex: &FakeRex, session: &FakeSession, block: &FakeBlock) -> Tab {
    open(ask(rex, Some(session.id()), Some(block.id())))
        .await
        .expect("the terminal attaches")
}

/// What an attach that found its session or terminal gone says.
async fn gone(options: RexTerminalOptions) -> RexGone {
    match open(options).await {
        Err(RexAttachError::Gone(gone)) => gone,
        Err(RexAttachError::Failed(error)) => panic!("the attach failed: {error:?}"),
        Ok(tab) => panic!("the attach found {}", tab.terminal.block_id()),
    }
}

/// A session `work` with one terminal.
fn one(rex: &FakeRex, screen: &str) -> (FakeBlock, FakeSession) {
    let block = rex.add_block("shell", screen);
    let session = rex.add_session("work", vec![vec![block.clone()]]);
    (block, session)
}

const PROMPT: &str = "alice@box:~$ ";

fn labels(rex: &FakeRex) -> Vec<String> {
    rex.sessions().iter().map(FakeSession::label).collect()
}

/// The requests in the order the server took them, a terminal's by their short names.
fn order(rex: &FakeRex) -> Vec<String> {
    rex.calls()
        .iter()
        .map(|call| call.method.replace("com.superlogical.terminal.", ""))
        .collect()
}

fn completed(code: Option<i32>, message: Option<&str>) -> TerminalEnding {
    TerminalEnding {
        reason: TerminalEndReason::Completed,
        code,
        message: message.map(str::to_string),
    }
}

/// What the client answers a request the server passed on, which it does before long.
async fn answered(asked: impl Future<Output = Value>) -> Value {
    tokio::time::timeout(Duration::from_secs(3), asked)
        .await
        .expect("the client answers")
}

mod attaching {
    use super::*;

    #[tokio::test]
    async fn takes_the_terminals_size_then_draws_its_screen_from_a_clean_slate() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "\x1b[1mhello\x1b[0m\r\nalice@box:~$ ");
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(
            tab.text(),
            format!("{RESET}\x1b[1mhello\x1b[0m\r\nalice@box:~$ ")
        );
        assert_eq!(tab.terminal.session_id(), session.id());
        assert_eq!(tab.terminal.block_id(), block.id());
        assert_eq!(block.size(), (100, 30));
        let order = order(&rex);
        let at = |method: &str| {
            order
                .iter()
                .position(|called| called == method)
                .unwrap_or_else(|| panic!("{method} was not asked: {order:?}"))
        };
        assert!(at("session.own_block") < at("resize"));
        assert!(at("resize") < at("data.connect"));
        assert!(at("data.connect") < at("format"));
        rex.stop().await;
    }

    #[tokio::test]
    async fn asks_for_the_screen_as_xterm_can_draw_it_unwrapped_untrimmed_without_the_palette() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let _tab = attach(&rex, &session, &block).await;
        let args = rex.calls_of("format")[0]["args"].clone();
        assert_eq!(args["format"], "vt");
        assert_eq!(args["unwrap"], true);
        assert_eq!(args["extra_modes"], true);
        assert_eq!(args["extra_scrolling_region"], true);
        assert_ne!(args["trim"], true);
        assert_eq!(args.get("extra_palette"), None);
        rex.stop().await;
    }

    #[tokio::test]
    async fn shows_output_that_follows_the_reading_after_the_screen() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "screen");
        let tab = attach(&rex, &session, &block).await;
        rex.output(&block, " and more");
        eventually("the output follows the screen", || {
            tab.text() == format!("{RESET}screen and more")
        })
        .await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_repeat_output_that_was_on_the_screen_it_read() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "prompt$ ");
        let readings = Arc::new(AtomicUsize::new(0));
        let counted = readings.clone();
        rex.on_format(move |rex, target| {
            let reading = counted.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if reading > 1 {
                    return;
                }
                // Arrives before the reading is answered, so the next reading holds it.
                rex.output(&target, "early");
                target.set_screen("prompt$ early");
                wait(30).await;
            }
        });
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(readings.load(Ordering::SeqCst), 2);
        assert_eq!(tab.text(), format!("{RESET}prompt$ early"));
        rex.output(&block, "!");
        eventually("the output follows the screen", || {
            tab.text() == format!("{RESET}prompt$ early!")
        })
        .await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn settles_for_a_few_readings_of_a_terminal_that_never_rests() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "busy");
        let readings = Arc::new(AtomicUsize::new(0));
        let counted = readings.clone();
        rex.on_format(move |rex, target| {
            counted.fetch_add(1, Ordering::SeqCst);
            async move {
                rex.output(&target, ".");
                wait(10).await;
            }
        });
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(readings.load(Ordering::SeqCst), 4);
        assert!(
            tab.text().starts_with(&format!("{RESET}busy")),
            "{:?}",
            tab.text()
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn reads_a_long_screen_page_by_page() {
        let rex = FakeRex::start().await;
        let lines = (0..400)
            .map(|index| format!("line {index} äöü"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let (block, session) = one(&rex, &lines);
        rex.set_page_bytes(1000);
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(tab.text(), format!("{RESET}{lines}"));
        assert!(rex.calls_of("blob_read").len() > 3);
        rex.stop().await;
    }

    #[tokio::test]
    async fn keeps_the_newest_end_of_a_scrollback_too_long_to_carry() {
        let rex = FakeRex::start().await;
        let count = 260_000;
        let lines = (0..count)
            .map(|index| format!("line {index} of the log"))
            .collect::<Vec<_>>()
            .join("\r\n");
        let (block, session) = one(&rex, &lines);
        rex.set_page_bytes(512 * 1024);
        let tab = attach(&rex, &session, &block).await;
        let drawn = tab.text();
        assert!(drawn.len() < lines.len());
        assert!(drawn.len() > 3 * 1024 * 1024);
        assert!(drawn.ends_with(&format!("line {} of the log", count - 1)));
        // The cut falls between whole lines, with colors reset across it.
        let parts: Vec<&str> = drawn[RESET.len()..].split("\x1b[0m").collect();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].ends_with("\r\n"));
        for part in parts {
            for line in part.split("\r\n").filter(|line| !line.is_empty()).take(50) {
                let number = line
                    .strip_prefix("line ")
                    .and_then(|rest| rest.strip_suffix(" of the log"))
                    .unwrap_or_else(|| panic!("a cut line: {line:?}"));
                assert!(
                    !number.is_empty() && number.bytes().all(|digit| digit.is_ascii_digit()),
                    "a cut line: {line:?}"
                );
            }
        }
        rex.stop().await;
    }

    #[tokio::test]
    async fn draws_again_when_a_full_screen_program_it_attached_behind_leaves() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "\x1b[?1049h\x1b[2Jeditor");
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(tab.text(), format!("{RESET}\x1b[?1049h\x1b[2Jeditor"));
        tab.clear();
        block.set_screen("history\r\nalice@box:~$ ");
        // The sequence that leaves the alternate screen, cut in two.
        rex.output(&block, "bye\x1b[?10");
        wait(20).await;
        rex.output(&block, "49l");
        eventually("the screen behind is drawn", || {
            tab.text()
                .contains(&format!("{RESET}history\r\nalice@box:~$ "))
        })
        .await;
        assert_eq!(rex.calls_of("format").len(), 2);
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_draw_again_for_a_program_that_started_after_it_attached() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.output(&block, "\x1b[?1049hvim\x1b[?1049l");
        eventually("the output arrives", || tab.text().contains("vim")).await;
        wait(120).await;
        assert_eq!(rex.calls_of("format").len(), 1);
        rex.stop().await;
    }
}

mod finding_the_terminal {
    use super::*;

    #[test]
    fn takes_the_terminal_in_focus_when_none_is_named() {
        let view = |active: &str| -> RexView {
            serde_json::from_value(json!({
                "session_id": "session:a",
                "active_window_id": active,
                "windows": [
                    { "window_id": "window:1", "layers": [{ "blocks": [{ "block_id": "block:1" }] }] },
                    {
                        "window_id": "window:2",
                        "focused_block_id": "block:3",
                        "layers": [{ "blocks": [{ "block_id": "block:2" }, { "block_id": "block:3" }] }],
                    },
                ],
            }))
            .unwrap()
        };
        assert_eq!(
            focused_terminal(&view("window:2")).as_deref(),
            Some("block:3")
        );
        assert_eq!(
            focused_terminal(&view("window:1")).as_deref(),
            Some("block:1")
        );
        let empty: RexView =
            serde_json::from_value(json!({ "session_id": "session:a", "windows": [] })).unwrap();
        assert_eq!(focused_terminal(&empty), None);
    }

    #[tokio::test]
    async fn gives_a_session_without_terminals_its_first_one() {
        let rex = FakeRex::start().await;
        let session = rex.add_session("empty", vec![]);
        let tab = open(ask(&rex, Some(session.id()), None)).await.unwrap();
        let windows = session.windows();
        assert_eq!(windows.len(), 1);
        assert_eq!(tab.terminal.block_id(), windows[0].blocks[0].id());
        rex.stop().await;
    }

    #[tokio::test]
    async fn finds_a_session_by_name_and_starts_it_when_there_is_none() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let first = open(RexTerminalOptions {
            session_name: Some("work".into()),
            ..ask(&rex, None, None)
        })
        .await
        .unwrap();
        assert_eq!(first.terminal.session_id(), session.id());
        assert_eq!(first.terminal.block_id(), block.id());
        let second = open(RexTerminalOptions {
            session_name: Some("new one".into()),
            ..ask(&rex, None, None)
        })
        .await
        .unwrap();
        assert_eq!(labels(&rex), ["work", "new one"]);
        assert_eq!(second.terminal.session_id(), rex.sessions()[1].id());
        assert_eq!(rex.calls_of("session.create")[0]["label"], "new one");
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_the_first_session_when_no_name_is_given_or_lets_the_server_name_a_new_one() {
        let rex = FakeRex::start().await;
        let empty = open(ask(&rex, None, None)).await.unwrap();
        assert_eq!(rex.sessions().len(), 1);
        assert_eq!(rex.calls_of("session.create")[0].get("label"), None);
        let again = open(ask(&rex, None, None)).await.unwrap();
        assert_eq!(again.terminal.session_id(), empty.terminal.session_id());
        assert_eq!(rex.sessions().len(), 1);
        rex.stop().await;
    }

    #[tokio::test]
    async fn starts_a_session_of_its_own_for_a_tab_that_asks_for_one_whatever_is_there() {
        let rex = FakeRex::start().await;
        let (_block, existing) = one(&rex, PROMPT);
        let own = |key: &str| RexTerminalOptions {
            start_key: Some(key.into()),
            ..ask(&rex, None, None)
        };
        let first = open(own("tab-1")).await.unwrap();
        let sessions = rex.sessions();
        assert_eq!(sessions.len(), 2);
        assert_eq!(first.terminal.session_id(), sessions[1].id());
        assert_ne!(first.terminal.session_id(), existing.id());
        assert_eq!(first.terminal.block_id(), sessions[1].blocks()[0].id());
        // The server names it, and the tab is told the name.
        assert_eq!(rex.calls_of("session.create")[0].get("label"), None);
        assert_eq!(first.terminal.session_name(), Some(sessions[1].label()));
        // Another tab gets another.
        let other = open(own("tab-2")).await.unwrap();
        let sessions = rex.sessions();
        assert_eq!(sessions.len(), 3);
        assert_eq!(other.terminal.session_id(), sessions[2].id());
        rex.stop().await;
    }

    #[tokio::test]
    async fn starts_one_session_for_a_tab_whose_attach_is_tried_twice() {
        let rex = FakeRex::start().await;
        let own = || RexTerminalOptions {
            start_key: Some("tab-1".into()),
            ..ask(&rex, None, None)
        };
        let first = open(own()).await.unwrap();
        let again = open(own()).await.unwrap();
        assert_eq!(again.terminal.session_id(), first.terminal.session_id());
        assert_eq!(rex.sessions().len(), 1);
        rex.stop().await;
    }

    #[tokio::test]
    async fn goes_back_to_the_session_it_knows_not_to_a_new_one_once_the_tab_has_one() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = open(RexTerminalOptions {
            start_key: Some("tab-1".into()),
            ..ask(&rex, Some(session.id()), Some(block.id()))
        })
        .await
        .unwrap();
        assert_eq!(tab.terminal.session_id(), session.id());
        assert_eq!(tab.terminal.block_id(), block.id());
        assert_eq!(rex.calls_of("session.create"), Vec::<Value>::new());
        rex.stop().await;
    }

    #[tokio::test]
    async fn opens_a_new_terminal_in_the_session_in_place_of_one_that_is_gone() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let gone = rex.add_block("shell", "");
        let tab = attach(&rex, &session, &gone).await;
        assert_eq!(tab.terminal.session_id(), session.id());
        assert_ne!(tab.terminal.block_id(), block.id());
        assert!(
            session
                .block_ids()
                .iter()
                .any(|id| id == tab.terminal.block_id())
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn opens_a_new_terminal_in_place_of_one_the_server_kept_after_its_program_ended_and_takes_that_one_away()
     {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "alice@box:~$ exit\r\n");
        let other = rex.add_block("shell", "");
        session.edit(|session| session.windows[0].blocks.push(other.clone()));
        block.edit(|block| block.exit = Some(7));
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(tab.terminal.session_id(), session.id());
        assert_ne!(tab.terminal.block_id(), block.id());
        // Not the terminal beside it either, which another tab may show.
        assert_ne!(tab.terminal.block_id(), other.id());
        let left = session.block_ids();
        assert!(left.iter().any(|id| id == tab.terminal.block_id()));
        assert!(left.iter().any(|id| id == other.id()));
        assert!(!left.iter().any(|id| id == block.id()));
        // A shell that takes input, not a screen nothing will be typed into again.
        wait(50).await;
        assert!(!tab.ended());
        assert_eq!(tab.terminal.ending(), None);
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_take_the_terminal_in_focus_when_nothing_runs_in_it_any_more() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        block.edit(|block| block.exit = Some(0));
        let tab = open(ask(&rex, Some(session.id()), None)).await.unwrap();
        assert_ne!(tab.terminal.block_id(), block.id());
        assert_eq!(session.block_ids(), [tab.terminal.block_id()]);
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_a_terminal_for_running_when_the_server_does_not_say() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        // An older server answers the question with a refusal.
        rex.refuse("process");
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(tab.terminal.block_id(), block.id());
        rex.stop().await;
    }

    #[tokio::test]
    async fn starts_the_session_again_by_its_name_when_it_has_ended() {
        let rex = FakeRex::start().await;
        let lost = rex.add_block("shell", "");
        let tab = open(RexTerminalOptions {
            session_name: Some("deploys".into()),
            ..ask(&rex, Some("session:ended"), Some(lost.id()))
        })
        .await
        .unwrap();
        assert_eq!(labels(&rex), ["deploys"]);
        let session = rex.sessions()[0].clone();
        assert_eq!(tab.terminal.session_id(), session.id());
        assert_eq!(tab.terminal.block_id(), session.blocks()[0].id());
        rex.stop().await;
    }

    #[tokio::test]
    async fn gives_tabs_that_come_back_together_one_session_and_a_terminal_each() {
        let rex = FakeRex::start().await;
        let exclusive = Arc::new(tokio::sync::Mutex::new(()));
        let tabs = join_all((0..3).map(|_| {
            open(RexTerminalOptions {
                session_name: Some("deploys".into()),
                exclusive: Some(exclusive.clone()),
                ..ask(
                    &rex,
                    Some("session:ended"),
                    Some(rex.add_block("shell", "").id()),
                )
            })
        }))
        .await;
        let tabs: Vec<Tab> = tabs.into_iter().map(Result::unwrap).collect();
        assert_eq!(rex.sessions().len(), 1);
        let sessions: HashSet<&str> = tabs.iter().map(|tab| tab.terminal.session_id()).collect();
        assert_eq!(sessions.len(), 1);
        let blocks: HashSet<&str> = tabs.iter().map(|tab| tab.terminal.block_id()).collect();
        assert_eq!(blocks.len(), 3);
        rex.stop().await;
    }

    #[tokio::test]
    async fn says_so_when_a_session_named_by_id_alone_cannot_be_attached() {
        let rex = FakeRex::start().await;
        let error = open(RexTerminalOptions {
            dial: Arc::new(|| Box::pin(async { Err(RexError::unreachable("nothing listens")) })),
            cols: 80,
            rows: 24,
            ..ask(&rex, Some("session:x"), None)
        })
        .await
        .err()
        .expect("nothing to attach to");
        assert!(
            matches!(&error, RexAttachError::Failed(failed) if failed.message.contains("nothing listens")),
            "{error:?}"
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn lets_go_of_the_server_when_attaching_fails() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        rex.set_reject_data(Some(2));
        let error = open(ask(&rex, Some(session.id()), Some(block.id())))
            .await
            .err()
            .expect("the stream is refused");
        assert!(
            error.to_string().contains("refused the terminal stream"),
            "{error:?}"
        );
        eventually("the connection is let go", || rex.control_count() == 0).await;
        rex.stop().await;
    }
}

mod a_tab_that_comes_back_by_itself {
    use super::*;

    /// What was started on the server: sessions and windows.
    fn made(rex: &FakeRex) -> Vec<FakeCall> {
        rex.calls()
            .into_iter()
            .filter(|call| {
                call.method.contains("session.create") || call.method.contains("session.new_window")
            })
            .collect()
    }

    /// The tab asks for what it had, and for nothing to be started.
    fn back(rex: &FakeRex, session: Option<&str>, block: Option<&str>) -> RexTerminalOptions {
        RexTerminalOptions {
            create: false,
            ..ask(rex, session, block)
        }
    }

    #[tokio::test]
    async fn attaches_to_its_terminal_as_before() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = open(back(&rex, Some(session.id()), Some(block.id())))
            .await
            .unwrap();
        assert_eq!(tab.terminal.block_id(), block.id());
        assert_eq!(tab.terminal.session_name().as_deref(), Some("work"));
        assert_eq!(made(&rex), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn says_that_its_session_has_ended_and_starts_nothing_under_its_name() {
        let rex = FakeRex::start().await;
        one(&rex, PROMPT);
        let lost = rex.add_block("shell", "");
        let error = gone(RexTerminalOptions {
            session_name: Some("deploys".into()),
            ..back(&rex, Some("session:ended"), Some(lost.id()))
        })
        .await;
        assert_eq!(error.what, RexGoneWhat::Session);
        assert_eq!(
            error.message,
            "The Rex session deploys has ended. Reconnecting starts it again."
        );
        assert_eq!(labels(&rex), ["work"]);
        assert_eq!(made(&rex), []);
        eventually("the connection is let go", || rex.control_count() == 0).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn starts_no_session_of_its_own() {
        let rex = FakeRex::start().await;
        one(&rex, PROMPT);
        let error = gone(RexTerminalOptions {
            start_key: Some("tab-1".into()),
            ..back(&rex, None, None)
        })
        .await;
        assert_eq!(error.what, RexGoneWhat::Session);
        assert_eq!(labels(&rex), ["work"]);
        assert_eq!(made(&rex), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_take_another_session_for_one_it_was_not_told_the_name_of() {
        let rex = FakeRex::start().await;
        one(&rex, PROMPT);
        // Without a name the first session does for a tab somebody asks for; a tab back by
        // itself wants its own.
        let error = gone(back(&rex, Some("session:ended"), None)).await;
        assert_eq!(
            error.message,
            "The Rex session has ended. Reconnecting starts it again."
        );
        assert_eq!(made(&rex), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn says_that_its_terminal_was_closed_and_opens_none_in_its_place() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let closed = rex.add_block("shell", "");
        let error = gone(back(&rex, Some(session.id()), Some(closed.id()))).await;
        assert_eq!(error.what, RexGoneWhat::Terminal);
        assert_eq!(session.blocks(), [block]);
        assert_eq!(made(&rex), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn counts_a_terminal_whose_program_has_ended_as_closed() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        block.edit(|block| block.exit = Some(0));
        gone(back(&rex, Some(session.id()), Some(block.id()))).await;
        assert_eq!(made(&rex), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn finds_a_session_started_again_under_its_name_but_not_a_terminal_in_it() {
        let rex = FakeRex::start().await;
        let (_block, session) = one(&rex, PROMPT);
        let closed = rex.add_block("shell", "");
        let error = gone(RexTerminalOptions {
            session_name: Some("work".into()),
            ..back(&rex, Some("session:ended"), Some(closed.id()))
        })
        .await;
        assert_eq!(error.what, RexGoneWhat::Terminal);
        assert_eq!(rex.sessions(), [session]);
        rex.stop().await;
    }

    #[tokio::test]
    async fn is_started_again_for_the_person_who_asks() {
        let rex = FakeRex::start().await;
        let lost = rex.add_block("shell", "");
        let named = |options: RexTerminalOptions| RexTerminalOptions {
            session_name: Some("deploys".into()),
            ..options
        };
        gone(named(back(&rex, Some("session:ended"), Some(lost.id())))).await;
        let tab = open(named(ask(&rex, Some("session:ended"), Some(lost.id()))))
            .await
            .unwrap();
        assert_eq!(labels(&rex), ["deploys"]);
        assert_eq!(tab.terminal.session_name().as_deref(), Some("deploys"));
        rex.stop().await;
    }
}

mod input {
    use super::*;

    #[tokio::test]
    async fn sends_what_is_typed_one_request_at_a_time_in_order() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.set_write_delay(Duration::from_millis(15));
        let keys = ["l", "s", " ", "-", "l", "\r"];
        tab.write(keys[0].as_bytes());
        // The first key is on its way while the others are typed.
        eventually("the first key goes out", || rex.writes_in_flight() == 1).await;
        for key in &keys[1..] {
            tab.write(key.as_bytes());
        }
        tab.drain().await;
        assert_eq!(block.written().concat(), "ls -l\r");
        assert_eq!(rex.max_writes_in_flight(), 1);
        // What piled up behind the first request went out together.
        let requests = block.written().len();
        assert!((2..6).contains(&requests), "{:?}", block.written());
        rex.stop().await;
    }

    #[tokio::test]
    async fn joins_a_character_that_arrives_in_two_pieces() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let euro = "€uro \u{1F600}".as_bytes();
        tab.write(&euro[..1]);
        tab.write(&euro[1..9]);
        tab.write(&euro[9..]);
        tab.drain().await;
        assert_eq!(block.written().concat(), "€uro \u{1F600}");
        rex.stop().await;
    }

    #[tokio::test]
    async fn cuts_a_large_paste_into_requests_without_splitting_a_character() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let paste = format!("{}x{}", "\u{1F600}".repeat(70_000), "\u{1F600}".repeat(10));
        tab.write(paste.as_bytes());
        tab.drain().await;
        let written = block.written();
        assert!(written.len() > 2);
        assert_eq!(written.concat(), paste);
        for part in &written {
            // As long as JavaScript counts a string, in which a character outside the basic
            // plane is two. A part that is text at all was not cut inside one.
            assert!(part.encode_utf16().count() <= 64 * 1024);
        }
        rex.stop().await;
    }

    #[tokio::test]
    async fn settles_drain_at_once_when_nothing_waits() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        assert!(tab.channels.feedback.tracks_written_input());
        let drained = tab.channels.feedback.until_written(tab.typed.get());
        assert_eq!(drained.now_or_never(), Some(()));
        rex.stop().await;
    }

    #[tokio::test]
    async fn has_no_break_to_send() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        assert!(tab.channels.feedback.reports_breaks());
        tab.channels
            .input
            .send(TransportInput::Break { duration_ms: 250 })
            .await
            .unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_secs(3),
            tab.channels.feedback.break_outcome(),
        )
        .await
        .expect("the BREAK is answered");
        assert!(
            matches!(&outcome, Some(BreakOutcome::Declined(why)) if why.contains("BREAK")),
            "{outcome:?}"
        );
        rex.stop().await;
    }
}

mod size_and_colors {
    use super::*;

    #[tokio::test]
    async fn follows_the_window_the_last_size_winning() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        tab.resize(120, 40);
        tab.resize(132, 43);
        tab.resize(90, 20);
        eventually("the terminal has the last size", || {
            block.size() == (90, 20)
        })
        .await;
        wait(50).await;
        assert_eq!(block.size(), (90, 20));
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_the_terminal_back_by_typing_after_another_client_resized_it() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        // Another client takes the terminal and makes it smaller.
        block.edit(|block| {
            block.owner = Some("client:other".into());
            block.cols = 60;
            block.rows = 15;
        });
        rex.message(
            &block,
            json!({ "type": "resize", "cols": 60, "rows": 15, "owner": "client:other" }),
        );
        wait(40).await;
        rex.clear_calls();
        tab.write(b"x");
        tab.drain().await;
        assert_eq!(order(&rex), ["session.own_block", "resize", "write"]);
        assert_eq!(block.size(), (100, 30));
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_claim_the_size_again_for_every_key() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        wait(40).await;
        rex.clear_calls();
        tab.write(b"a");
        tab.drain().await;
        let methods: Vec<String> = rex.calls().into_iter().map(|call| call.method).collect();
        assert_eq!(methods, ["com.superlogical.terminal.write"]);
        rex.stop().await;
    }

    #[tokio::test]
    async fn tells_the_server_the_windows_colors_the_newest_winning() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        tab.terminal.set_colors(RexColors {
            foreground: Some("#111111".into()),
            background: Some("#fdf6e3".into()),
            ..RexColors::default()
        });
        tab.terminal.set_colors(RexColors {
            foreground: Some("#d6deeb".into()),
            background: Some("#011627".into()),
            cursor: Some("#80a4c2".into()),
            palette: vec![(1, "#ef5350".into()), (12, "#82aaff".into())],
        });
        let newest = json!({
            "foreground": "#d6deeb",
            "background": "#011627",
            "cursor": "#80a4c2",
            "palette": ["1=#ef5350", "12=#82aaff"],
        });
        eventually("the server has the newest colors", || {
            block.theme().as_ref() == Some(&newest)
        })
        .await;
        rex.stop().await;
    }
}

mod endings {
    use super::*;

    #[tokio::test]
    async fn reports_the_exit_status_of_the_terminals_program() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.exit(&block, 7, false);
        tab.until_ended().await;
        // How the program ended, not that the server closed the terminal after it.
        assert_eq!(tab.terminal.ending(), Some(completed(Some(7), None)));
        eventually("the connection is let go", || rex.control_count() == 0).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_a_terminal_the_server_left_behind_after_its_program_ended_out_of_the_session() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.exit(&block, 7, true);
        tab.until_ended().await;
        assert_eq!(tab.terminal.ending(), Some(completed(Some(7), None)));
        // Nothing is left for the sidebar to list, or for the tab to come back to.
        let left: Vec<FakeBlock> = rex
            .sessions()
            .iter()
            .flat_map(FakeSession::blocks)
            .collect();
        assert!(!left.contains(&block));
        eventually("the connection is let go", || rex.control_count() == 0).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn tells_of_the_exit_even_when_the_server_does_not_answer_the_tidying_up() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.stall("block.close");
        rex.message(&block, json!({ "type": "child_exited", "exit_code": 3 }));
        eventually_within(Duration::from_secs(3), "the terminal ends", || tab.ended()).await;
        assert_eq!(tab.terminal.ending(), Some(completed(Some(3), None)));
        rex.stop().await;
    }

    #[tokio::test]
    async fn tells_a_listener_that_comes_after_the_end() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.exit(&block, 0, false);
        tab.until_ended().await;
        // Whoever asks after the end is told at once: the events are over, and how.
        let late = tab.terminal.channels();
        assert!(matches!(late.events.recv().now_or_never(), Some(Err(_))));
        assert!(late.feedback.is_closed());
        assert!(tab.terminal.closed());
        assert_eq!(tab.terminal.ending(), Some(completed(Some(0), None)));
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_a_terminal_another_client_closed() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.close_block(&block);
        tab.until_ended().await;
        assert_eq!(
            tab.terminal.ending(),
            Some(completed(
                None,
                Some("The terminal was closed on the Rex server.")
            ))
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_a_terminal_that_is_gone_when_typed_into() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        // Gone without a word: no event, and the stream still open.
        session.edit(|session| session.windows[0].blocks.clear());
        tab.write(b"x");
        tab.until_ended().await;
        assert_eq!(
            tab.terminal.ending().map(|ending| ending.reason),
            Some(TerminalEndReason::Completed)
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_a_lost_server_as_a_lost_connection() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.drop_controls();
        tab.until_ended().await;
        assert_eq!(
            tab.terminal.ending().map(|ending| ending.reason),
            Some(TerminalEndReason::Disconnected)
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn opens_the_stream_again_and_draws_anew_when_only_the_stream_broke() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "before");
        let tab = attach(&rex, &session, &block).await;
        tab.clear();
        block.set_screen("after");
        rex.drop_streams(&block, 1011, "restart");
        eventually("the screen is drawn anew", || {
            tab.text() == format!("{RESET}after")
        })
        .await;
        assert!(!tab.ended());
        assert_eq!(rex.calls_of("data.connect").len(), 2);
        rex.output(&block, "!");
        eventually("the output follows the screen", || {
            tab.text() == format!("{RESET}after!")
        })
        .await;
        assert_eq!(tab.terminal.ending(), None);
        assert!(!tab.terminal.closed());
        rex.stop().await;
    }

    #[tokio::test]
    async fn gives_up_on_a_stream_that_keeps_breaking() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        for _round in 0..4 {
            if tab.terminal.closed() {
                break;
            }
            let connects = rex.calls_of("data.connect").len();
            rex.drop_streams(&block, 1011, "");
            eventually("the stream is asked for again", || {
                tab.terminal.closed() || rex.calls_of("data.connect").len() > connects
            })
            .await;
            eventually("the stream is open again", || {
                tab.terminal.closed() || block.stream_count() > 0
            })
            .await;
            wait(120).await;
        }
        tab.until_ended().await;
        assert_eq!(
            tab.terminal.ending().map(|ending| ending.reason),
            Some(TerminalEndReason::Disconnected)
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn detaches_without_a_word_and_leaves_the_terminal_running() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        tab.terminal.close();
        assert!(tab.terminal.closed());
        assert!(tab.channels.events.is_closed());
        assert_eq!(tab.terminal.ending(), None);
        tab.until_ended().await;
        eventually("the connection is let go", || rex.control_count() == 0).await;
        assert!(session.windows()[0].blocks.contains(&block));
        assert_eq!(rex.calls_of("block.close"), Vec::<Value>::new());
        // Nothing more is sent after it.
        tab.write(b"late");
        tab.resize(10, 10);
        wait(30).await;
        assert_eq!(block.written(), Vec::<String>::new());
        assert_eq!(block.size(), (100, 30));
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_the_callers_word_for_a_connection_lost_underneath() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        tab.terminal.lost("The SSH transport closed unexpectedly.");
        assert_eq!(
            tab.terminal.ending(),
            Some(TerminalEnding {
                reason: TerminalEndReason::Disconnected,
                code: None,
                message: Some("The SSH transport closed unexpectedly.".into()),
            })
        );
        rex.stop().await;
    }

    /// Upstream pauses the terminal; here a window that does not read is the pause. What
    /// waits for it is a bounded number of pieces, and past them the stream is not read, so
    /// nothing is lost and nothing piles up without end.
    #[tokio::test]
    async fn holds_output_back_while_the_window_is_paused() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "s");
        let tab = attach(&rex, &session, &block).await;
        tab.pause(true);
        // The reader may have asked for one more piece before it heard of the pause.
        wait(10).await;
        rex.output(&block, "held");
        wait(60).await;
        assert_eq!(tab.text(), format!("{RESET}s"));
        // Far more than is kept for a window that does not read.
        let lines: Vec<String> = (0..2000).map(|index| format!("line {index}\r\n")).collect();
        for line in &lines {
            rex.output(&block, line);
        }
        wait(60).await;
        assert_eq!(tab.text(), format!("{RESET}s"));
        assert!(tab.channels.events.len() < lines.len());
        tab.pause(false);
        let all = format!("{RESET}sheld{}", lines.concat());
        eventually("what was held arrives", || tab.text() == all).await;
        rex.stop().await;
    }
}

mod what_the_programs_report {
    use super::*;

    fn base64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    #[tokio::test]
    async fn follows_the_screen_it_draws_so_a_window_that_attaches_late_knows_who_waits_for_the_person()
     {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "Run the tests? [y/n] ");
        block.edit(|block| {
            block.status = vec![
                json!({ "id": "build", "state": "done", "app": "make", "title": "Built", "updated_at": "2026-01-01T10:00:00Z" }),
                json!({
                    "id": "tests",
                    "state": "blocked",
                    "kind": "permission",
                    "app": "make",
                    "effective_app": "runner",
                    "title": "Tests",
                    "msg": "Run the tests?",
                    "updated_at": "2026-01-01T10:00:05Z",
                }),
                json!({ "id": "lint", "state": "working", "progress": 40, "app": "make", "updated_at": "2026-01-01T10:00:02Z" }),
            ];
        });
        let tab = attach(&rex, &session, &block).await;
        // What is over is not told again: a window would announce it as news. The rest comes
        // oldest first.
        assert_eq!(
            tab.text(),
            format!(
                "{RESET}Run the tests? [y/n] \
                 \x1b]7501;state=working:id=lint:progress=40:app=make\x1b\\\
                 \x1b]7501;state=blocked:id=tests:kind=permission:app=runner:title={}:msg={}\x1b\\",
                base64("Tests"),
                base64("Run the tests?")
            )
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn is_left_out_where_the_server_does_not_keep_it() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        rex.refuse("program_status");
        let tab = attach(&rex, &session, &block).await;
        assert_eq!(tab.text(), format!("{RESET}{PROMPT}"));
        rex.stop().await;
    }

    #[tokio::test]
    async fn never_carries_a_control_character_or_an_id_a_window_cannot_read_into_the_output() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "");
        block.edit(|block| {
            block.status = vec![
                json!({ "id": "a b", "state": "working", "app": "make" }),
                json!({ "state": "blocked", "app": "bad app", "title": "one\x1b]0;two\x07", "msg": "x".repeat(5000) }),
            ];
        });
        let tab = attach(&rex, &session, &block).await;
        let text = tab.text();
        let reports = &text[RESET.len()..];
        assert_eq!(
            reports
                .split("\x1b\\")
                .filter(|report| !report.is_empty())
                .count(),
            1
        );
        assert!(
            reports.starts_with("\x1b]7501;state=blocked:title="),
            "{reports:?}"
        );
        let fields: std::collections::HashMap<&str, &str> = reports
            ["\x1b]7501;".len()..reports.len() - 2]
            .split(':')
            .map(|pair| pair.split_once('=').expect("a field and its value"))
            .collect();
        let decoded = |field: &str| {
            base64::engine::general_purpose::STANDARD
                .decode(fields[field])
                .expect("base64")
        };
        assert_eq!(decoded("title"), b"one ]0;two");
        assert_eq!(decoded("msg").len(), 2048);
        assert_eq!(fields.get("app"), None);
        rex.stop().await;
    }
}

mod what_the_server_says_meanwhile {
    use super::*;

    fn renamed(heard: &Heard) -> Vec<RexTerminalNotice> {
        heard
            .all()
            .into_iter()
            .filter(|notice| matches!(notice, RexTerminalNotice::Renamed { .. }))
            .collect()
    }

    /// The link the terminal asks about in its notice number `at`.
    fn asked(heard: &Heard, at: usize) -> (String, String) {
        match &heard.all()[at] {
            RexTerminalNotice::Open { id, url } => (id.clone(), url.clone()),
            other => panic!("not a link to open: {other:?}"),
        }
    }

    fn code(answer: &Value) -> &str {
        answer["error"]["code"].as_str().unwrap_or_default()
    }

    #[tokio::test]
    async fn tells_of_a_session_a_program_renamed_and_asks_for_it_by_that_name_from_then_on() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = open(RexTerminalOptions {
            session_name: Some("work".into()),
            ..ask(&rex, Some(session.id()), Some(block.id()))
        })
        .await
        .unwrap();
        let notices = heard(&tab);
        rex.rename(&session, "fix-login-redirect");
        let news = RexTerminalNotice::Renamed {
            name: "fix-login-redirect".into(),
        };
        eventually("the new name is told", || notices.all().contains(&news)).await;
        assert_eq!(
            tab.terminal.session_name().as_deref(),
            Some("fix-login-redirect")
        );
        // The same name again is no news.
        rex.rename(&session, "fix-login-redirect");
        wait(50).await;
        assert_eq!(renamed(&notices).len(), 1);
        rex.stop().await;
    }

    #[tokio::test]
    async fn tells_once_of_changes_that_come_together_and_once_more_for_what_follows() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let other = rex.add_block("shell", "");
        session.edit(|session| {
            session.windows.push(FakeWindow {
                id: "window:2".into(),
                label: "Tests".into(),
                focused: Some(other.id().into()),
                blocks: vec![other.clone()],
                layout: None,
            });
        });
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        for state in ["working", "blocked", "working", "done", "idle"] {
            rex.block_event(
                &other,
                "program_status_changed",
                json!({ "id": "x", "record": { "state": state } }),
            );
        }
        wait(60).await;
        assert_eq!(notices.all(), [RexTerminalNotice::Changed]);
        eventually_within(Duration::from_millis(1500), "what followed is told", || {
            notices.len() == 2
        })
        .await;
        assert_eq!(
            notices.all(),
            [RexTerminalNotice::Changed, RexTerminalNotice::Changed]
        );
        wait(350).await;
        assert_eq!(notices.len(), 2);
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_a_program_that_only_counts_its_progress_up_for_no_news() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        let working = |record: Value| json!({ "id": "build", "record": record });
        rex.block_event(
            &block,
            "program_status_changed",
            working(json!({ "state": "working", "app": "make", "progress": 1 })),
        );
        notices.until(1).await;
        wait(300).await;
        for progress in 2..=40 {
            rex.block_event(
                &block,
                "program_status_changed",
                working(json!({ "state": "working", "app": "make", "progress": progress })),
            );
        }
        wait(350).await;
        assert_eq!(notices.len(), 1);
        // What it says changes, or it is done, or the report is taken back: that is news again.
        rex.block_event(
            &block,
            "program_status_changed",
            working(json!({ "state": "working", "app": "make", "msg": "Linking", "progress": 41 })),
        );
        notices.until(2).await;
        wait(300).await;
        rex.block_event(
            &block,
            "program_status_removed",
            json!({ "ids": ["build"], "reason": "cleared" }),
        );
        notices.until(3).await;
        wait(300).await;
        rex.block_event(
            &block,
            "program_status_changed",
            working(json!({ "state": "working", "app": "make", "msg": "Linking", "progress": 42 })),
        );
        notices.until(4).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_a_title_a_shell_sets_again_at_every_prompt_for_no_news() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        let prompt = || json!({ "title": "alice@box: ~", "owner": { "pid": 127, "name": "bash" } });
        rex.block_event(&block, "title_changed", prompt());
        notices.until(1).await;
        wait(300).await;
        rex.block_event(&block, "title_changed", prompt());
        rex.block_event(&block, "bell", json!({}));
        rex.block_event(&block, "clipboard_written", json!({ "bytes": 12 }));
        wait(80).await;
        assert_eq!(notices.len(), 1);
        rex.block_event(
            &block,
            "title_changed",
            json!({ "title": "vim notes.md", "owner": { "pid": 300, "name": "vim.basic" } }),
        );
        rex.block_event(
            &block,
            "process_changed",
            json!({ "generation": 2, "foreground": { "name": "vim", "cwd": "/home/alice" } }),
        );
        eventually_within(Duration::from_millis(1500), "the new title is told", || {
            notices.len() > 1
        })
        .await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn takes_a_spinner_that_turns_ahead_of_a_title_for_no_news_and_a_links_other_name_for_none()
     {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        let owner = json!({ "pid": 323, "name": "2.1.340" });
        rex.block_event(
            &block,
            "title_changed",
            json!({ "title": "\u{2733} Fix the login redirect", "owner": owner }),
        );
        notices.until(1).await;
        wait(300).await;
        for frame in ["\u{2802}", "\u{2810}", "\u{2802}", "\u{2810}", "\u{2733}"] {
            rex.block_event(
                &block,
                "title_changed",
                json!({ "title": format!("{frame} Fix the login redirect"), "owner": owner }),
            );
        }
        wait(350).await;
        assert_eq!(notices.len(), 1);
        // The program by the name it was started by: the file behind the link changing is
        // nothing a list shows.
        rex.block_event(
            &block,
            "process_changed",
            json!({
                "generation": 2,
                "foreground": { "pid": 323, "name": "2.1.340", "argv0": "tool", "cwd": "/src" },
            }),
        );
        notices.until(2).await;
        wait(300).await;
        rex.block_event(
            &block,
            "process_changed",
            json!({
                "generation": 3,
                "foreground": { "pid": 323, "name": "2.1.341", "argv0": "tool", "cwd": "/src" },
            }),
        );
        wait(350).await;
        assert_eq!(notices.len(), 2);
        // What the title says changing is news, and so is who says it.
        rex.block_event(
            &block,
            "title_changed",
            json!({ "title": "\u{2802} Write the tests", "owner": owner }),
        );
        notices.until(3).await;
        wait(300).await;
        rex.block_event(
            &block,
            "title_changed",
            json!({ "title": "Write the tests", "owner": { "pid": 127, "name": "bash" } }),
        );
        notices.until(4).await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn hears_nothing_of_another_session_and_nothing_after_it_closed() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let elsewhere = rex.add_session("other", vec![vec![rex.add_block("shell", "")]]);
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        rex.rename(&elsewhere, "renamed");
        wait(60).await;
        assert_eq!(notices.all(), []);
        tab.terminal.close();
        rex.rename(&session, "late");
        wait(60).await;
        assert_eq!(notices.all(), []);
        rex.stop().await;
    }

    #[tokio::test]
    async fn passes_a_link_a_program_wants_opened_to_the_window_and_the_windows_answer_back() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        let notices = heard(&tab);
        let opened = rex.perform(
            &block,
            "client.url.open",
            json!({ "url": "https://example.test/login?code=1" }),
        );
        notices.until(1).await;
        let (id, url) = asked(&notices, 0);
        assert_eq!(url, "https://example.test/login?code=1");
        tab.terminal.answer_open(&id, Ok(()));
        assert_eq!(answered(opened).await, json!({ "result": null }));
        // One answer per link: a second one goes nowhere.
        tab.terminal.answer_open(&id, Err(Some("late".into())));

        let refused = rex.perform(
            &block,
            "client.url.open",
            json!({ "url": "http://localhost:3000/" }),
        );
        notices.until(2).await;
        let (id, _url) = asked(&notices, 1);
        tab.terminal
            .answer_open(&id, Err(Some("Opening links is turned off.".into())));
        assert_eq!(
            answered(refused).await,
            json!({ "error": { "code": "refused", "message": "Opening links is turned off." } })
        );
        rex.stop().await;
    }

    #[tokio::test]
    async fn answers_what_no_window_can_do_right_away() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        // Nothing listens yet: there is no window to open a link in.
        let nowhere = rex.perform(
            &block,
            "client.url.open",
            json!({ "url": "https://example.test/" }),
        );
        assert_eq!(code(&answered(nowhere).await), "not_supported");
        let notices = heard(&tab);
        let clipboard = rex.perform(&block, "client.clipboard.read", json!({}));
        assert_eq!(code(&answered(clipboard).await), "not_supported");
        let nothing = rex.perform(&block, "client.url.open", json!({}));
        assert_eq!(code(&answered(nothing).await), "refused");
        let long = rex.perform(
            &block,
            "client.url.open",
            json!({ "url": format!("https://example.test/{}", "a".repeat(3000)) }),
        );
        assert_eq!(code(&answered(long).await), "refused");
        assert_eq!(notices.all(), []);
        rex.stop().await;
    }
}

/// Not upstream's cases: what was wrong in this crate's terminal and is kept right by these.
mod found_while_porting {
    use super::*;

    #[tokio::test]
    async fn attaches_when_the_stream_breaks_while_the_screen_is_first_read() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, "screen");
        let readings = Arc::new(AtomicUsize::new(0));
        let counted = readings.clone();
        rex.on_format(move |rex, target| {
            let reading = counted.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if reading == 1 {
                    // The terminal hears of the broken stream before the reading is answered.
                    rex.drop_streams(&target, 1011, "restart");
                    wait(50).await;
                }
            }
        });
        let attached = open(ask(&rex, Some(session.id()), Some(block.id())));
        let tab = tokio::time::timeout(Duration::from_secs(5), attached)
            .await
            .expect("the attach settles")
            .expect("the terminal attaches");
        assert_eq!(tab.text(), format!("{RESET}screen"));
        assert_eq!(rex.calls_of("data.connect").len(), 2);
        rex.output(&block, "!");
        eventually("the output follows the screen", || {
            tab.text() == format!("{RESET}screen!")
        })
        .await;
        rex.stop().await;
    }

    #[tokio::test]
    async fn types_on_after_a_resize_the_server_refused_while_another_waited() {
        let rex = FakeRex::start().await;
        let (block, session) = one(&rex, PROMPT);
        let tab = attach(&rex, &session, &block).await;
        rex.clear_calls();
        rex.refuse("resize");
        // The second size is asked for while the first is on its way, and that one fails.
        tab.resize(120, 40);
        tab.resize(132, 43);
        eventually("the size is refused", || {
            order(&rex).iter().any(|method| method == "resize")
        })
        .await;
        wait(30).await;
        // Typing takes the size first, since the terminal does not have the window's.
        tab.write(b"x");
        tab.drain().await;
        assert_eq!(block.written(), ["x"]);
        rex.stop().await;
    }
}
