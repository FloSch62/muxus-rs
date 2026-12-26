//! Port of `tests/unit/server/tmux-panes.test.ts`.

use std::cell::RefCell;
use std::time::Duration;

use muxus_core::tmux::{LayoutDirection, SessionLayout, SplitSide, TmuxAction, TmuxMade};

use super::{eventually, has_all, id};
use crate::control::{TmuxError, TmuxErrorCode};
use crate::hosts::{MaxAge, TmuxAttachError, TmuxAttachOptions, TmuxHost, TmuxHosts};
use crate::link::{
    EndingReason, TerminalEnding, TmuxGoneWhat, TmuxTerminal, TmuxTerminalEvent, TmuxTerminalNotice,
};
use crate::screen::{PaneState, capture_commands, draw_pane, parse_pane_state};
use crate::testing::{FakePane, FakeTmux};

fn state() -> PaneState {
    PaneState {
        pane_width: 80,
        pane_height: 24,
        cursor_x: 2,
        cursor_y: 1,
        cursor_flag: 1,
        wrap_flag: 1,
        scroll_region_lower: 23,
        ..PaneState::default()
    }
}

fn blocks(blocks: &[&[&str]]) -> Vec<Vec<String>> {
    blocks
        .iter()
        .map(|block| block.iter().map(|line| (*line).to_owned()).collect())
        .collect()
}

fn drawn(state: &PaneState, captured: &[&[&str]]) -> String {
    String::from_utf8(draw_pane(state, &blocks(captured), |pending| pending)).expect("text")
}

// --- drawing a pane's screen for a window that has not seen it ---------------------------

#[test]
fn reads_what_tmux_says_of_the_pane_s_terminal() {
    let said = |line: &str| parse_pane_state(&[line.to_owned()]);
    assert_eq!(
        said("80,24,2,1,0,0,0,120,1,0,0,0,1,0,0,0,0,1,0,1,0,23"),
        Some(PaneState {
            history_size: 120,
            mouse_sgr_flag: 1,
            bracket_paste_flag: 1,
            ..state()
        })
    );
    // A tmux that does not know a name leaves its place empty: lines wrap and the cursor
    // shows.
    let sparse = said("80,24,2,1,0,,,0,,0,0,0,,0,0,0,0,0,0,0,0,23").expect("a state");
    assert_eq!((sparse.cursor_flag, sparse.wrap_flag), (1, 1));
    assert_eq!(said("80,24"), None);
    assert_eq!(said("0,0,0,0,0,0,0,0,1,0,0,0,1,0,0,0,0,0,0,0,0,0"), None);
    assert_eq!(parse_pane_state(&[]), None);
}

#[test]
fn asks_for_the_scrollback_and_the_screen_and_for_both_screens_under_a_full_screen_program() {
    let shown = |alternate_on: i64, history_size: i64| {
        let state = PaneState {
            alternate_on,
            history_size,
            ..PaneState::default()
        };
        capture_commands("%1", &state).expect("commands")
    };
    assert_eq!(
        shown(0, 0),
        [
            "capture-pane -p -e -J -S - -t '%1'",
            "capture-pane -p -P -C -t '%1'"
        ]
    );
    assert_eq!(
        shown(1, 40),
        [
            "capture-pane -p -e -J -S - -E -1 -t '%1'",
            "capture-pane -p -e -J -a -q -t '%1'",
            "capture-pane -p -e -N -t '%1'",
            "capture-pane -p -P -C -t '%1'",
        ]
    );
    // Without scrollback tmux would answer with a line of the screen: nothing is asked.
    assert_eq!(shown(1, 0)[0], "display-message -p ''");
}

#[test]
fn writes_a_reset_the_lines_the_modes_and_the_cursor() {
    let state = PaneState {
        bracket_paste_flag: 1,
        keypad_cursor_flag: 1,
        ..state()
    };
    assert_eq!(
        drawn(&state, &[&["$ ls", "a  b", "$ "], &[]]),
        "\x1bc\x1b(B\x1b)0$ ls\r\na  b\r\n$ \x1b[0m\x0f\x1b[?1h\x1b[?2004h\x1b[2;3H"
    );
}

#[test]
fn hides_the_cursor_and_sets_the_scrolling_region_where_the_program_did() {
    let state = PaneState {
        cursor_flag: 0,
        scroll_region_upper: 1,
        scroll_region_lower: 20,
        wrap_flag: 0,
        ..state()
    };
    assert!(drawn(&state, &[&["x"], &[]]).ends_with("\x1b[2;21r\x1b[?7l\x1b[2;3H\x1b[?25l"));
}

#[test]
fn puts_the_shell_s_screen_under_the_program_s_as_it_happened() {
    let state = PaneState {
        alternate_on: 1,
        history_size: 3,
        alternate_saved_x: 4,
        alternate_saved_y: 2,
        ..state()
    };
    assert_eq!(
        drawn(
            &state,
            &[
                &["old 1", "old 2"],
                &["$ less notes"],
                &["NOTES", "(END)"],
                &[]
            ]
        ),
        "\x1bc\x1b(B\x1b)0old 1\r\nold 2\r\n$ less notes\x1b[0m\x0f\x1b[3;5H\x1b[?1049h\x1b[HNOTES\r\n(END)\x1b[0m\x0f\x1b[2;3H"
    );
}

#[test]
fn ends_with_the_start_of_an_escape_sequence_the_pane_has_not_finished() {
    let drawn = draw_pane(&state(), &blocks(&[&["$ "], &[r"\033[3"]]), |pending| {
        pending
    });
    assert_eq!(&drawn[drawn.len() - 3..], b"\x1b[3");
}

// --- tabs attached to a host's tmux -----------------------------------------------------

/// What a tab was told so far, read off its terminal whenever it is asked.
struct Tab<'a> {
    terminal: &'a TmuxTerminal,
    chunks: RefCell<Vec<u8>>,
    notices: RefCell<Vec<TmuxTerminalNotice>>,
    closed: RefCell<bool>,
}

fn watch(terminal: &TmuxTerminal) -> Tab<'_> {
    Tab {
        terminal,
        chunks: RefCell::default(),
        notices: RefCell::default(),
        closed: RefCell::default(),
    }
}

impl Tab<'_> {
    fn hear(&self) {
        while let Some(event) = self.terminal.try_next() {
            match event {
                TmuxTerminalEvent::Data(data) => self.chunks.borrow_mut().extend(data),
                TmuxTerminalEvent::Notice(notice) => self.notices.borrow_mut().push(notice),
                TmuxTerminalEvent::Closed(_) => *self.closed.borrow_mut() = true,
            }
        }
    }

    fn text(&self) -> String {
        self.hear();
        String::from_utf8_lossy(&self.chunks.borrow()).into_owned()
    }

    fn notices(&self) -> Vec<TmuxTerminalNotice> {
        self.hear();
        self.notices.borrow().clone()
    }

    fn sizes(&self) -> Vec<(u32, u32)> {
        self.notices()
            .iter()
            .filter_map(|notice| match notice {
                TmuxTerminalNotice::Size { cols, rows } => Some((*cols, *rows)),
                _ => None,
            })
            .collect()
    }

    fn size(&self) -> Option<(u32, u32)> {
        self.sizes().last().copied()
    }

    fn folders(&self) -> Vec<String> {
        self.notices()
            .iter()
            .filter_map(|notice| match notice {
                TmuxTerminalNotice::Folder { path } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    fn closed(&self) -> bool {
        self.hear();
        *self.closed.borrow()
    }
}

struct Setup {
    tmux: FakeTmux,
    hosts: TmuxHosts,
    host: TmuxHost,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.hosts.close();
    }
}

fn setup() -> Setup {
    let tmux = FakeTmux::new();
    let host = TmuxHost {
        key: "conn-1".to_owned(),
        run: tmux.run(),
        open: Some(tmux.open()),
    };
    Setup {
        tmux,
        hosts: TmuxHosts::new(),
        host,
    }
}

/// What a tab asks for, as the tests of the TypeScript ask: started if need be, 90 by 25.
fn ask() -> TmuxAttachOptions {
    TmuxAttachOptions {
        create: true,
        cols: 90,
        rows: 25,
        ..TmuxAttachOptions::default()
    }
}

fn pane_of(session: &str, block: &str) -> TmuxAttachOptions {
    TmuxAttachOptions {
        session_id: Some(id(session)),
        block_id: Some(id(block)),
        ..ask()
    }
}

impl Setup {
    async fn attach(&self, options: TmuxAttachOptions) -> Result<TmuxTerminal, TmuxAttachError> {
        self.hosts.attach(&self.host, &options).await
    }

    async fn attached(&self, options: TmuxAttachOptions) -> TmuxTerminal {
        self.attach(options).await.expect("attached")
    }

    fn lines(&self) -> Vec<String> {
        self.tmux.with(|state| state.lines.clone())
    }

    fn pane_size(&self, pane: &str) -> (u32, u32) {
        self.tmux.with(|state| {
            let pane = state.pane(pane);
            (pane.cols, pane.rows)
        })
    }

    fn sessions(&self) -> usize {
        self.tmux.with(|state| state.sessions.len())
    }

    fn windows(&self, session: usize) -> usize {
        self.tmux
            .with(|state| state.sessions[session].windows.len())
    }

    fn opened(&self) -> usize {
        self.tmux.with(|state| state.opened)
    }
}

const TEN_SECONDS: MaxAge = MaxAge::Within(Duration::from_secs(10));

fn new_session(name: &str) -> TmuxAction {
    TmuxAction::NewSession {
        name: Some(name.to_owned()),
    }
}

#[tokio::test(start_paused = true)]
async fn reads_a_host_once_for_the_lists_that_ask_every_few_seconds_and_again_after_acting() {
    let Setup { tmux, hosts, host } = &setup();
    tmux.add_plain_session("work");
    let sessions = |reading: muxus_core::tmux::TmuxReadingResponse| {
        reading.environment.map(|tmux| tmux.sessions.len())
    };
    assert_eq!(sessions(hosts.read(host, TEN_SECONDS).await), Some(1));
    hosts.read(host, TEN_SECONDS).await;
    assert_eq!(tmux.probed("tmux-list"), 1);
    // Asked for as it is now.
    hosts.read(host, MaxAge::Fresh).await;
    assert_eq!(tmux.probed("tmux-list"), 2);
    hosts.act(host, &new_session("logs")).await;
    assert_eq!(sessions(hosts.read(host, TEN_SECONDS).await), Some(2));
    assert_eq!(tmux.probed("tmux-list"), 3);
}

#[tokio::test(start_paused = true)]
async fn acts_with_the_version_the_host_listed_its_tmux_as() {
    let old = setup();
    old.tmux.with(|state| state.version = "tmux 3.1".to_owned());
    old.hosts.act(&old.host, &new_session("old")).await;
    assert!(has_all(&old.tmux.last_ran(), &["new-session", "-s", "old"]));
    assert!(!old.tmux.last_ran().contains(&"-e".to_owned()));

    let current = setup();
    current.hosts.act(&current.host, &new_session("new")).await;
    assert!(has_all(
        &current.tmux.last_ran(),
        &["-e", "COLORTERM=truecolor"]
    ));
}

#[tokio::test(start_paused = true)]
async fn starts_the_session_a_tab_asks_for_with_the_color_it_draws() {
    let setup = setup();
    let _terminal = setup
        .attached(TmuxAttachOptions {
            session_name: Some("work".to_owned()),
            ..ask()
        })
        .await;
    let started = setup.tmux.with(|state| {
        state
            .ran
            .iter()
            .find(|words| words.contains(&"new-session".to_owned()))
            .cloned()
    });
    assert!(has_all(
        &started.expect("started"),
        &["-e", "COLORTERM=truecolor", "-s", "work"]
    ));
}

#[tokio::test(start_paused = true)]
async fn draws_the_pane_as_it_is_at_the_size_the_tab_has_room_for_and_follows_what_it_prints() {
    let setup = setup();
    let session = setup.tmux.add_session(
        "work",
        vec![vec![
            FakePane::new()
                .screen(&["$ make", "done", "$ "])
                .cursor(2, 2),
        ]],
    );
    let terminal = setup.attached(pane_of(&session, "%0")).await;
    assert_eq!(terminal.session_id(), id("$0"));
    assert_eq!(terminal.block_id(), id("%0"));
    assert_eq!(terminal.session_name().as_deref(), Some("work"));
    assert_eq!(terminal.pane(), "%0");
    let tab = watch(&terminal);
    assert_eq!(
        tab.text(),
        "\x1bc\x1b(B\x1b)0$ make\r\ndone\r\n$ \x1b[0m\x0f\x1b[3;3H"
    );
    assert_eq!(tab.size(), Some((90, 25)));
    assert_eq!(setup.pane_size("%0"), (90, 25));

    setup.tmux.client().output("%0", "hello\r\n");
    eventually("the pane's output", || tab.text().ends_with("hello\r\n")).await;
    // What another pane of the session prints is not this tab's.
    setup.tmux.client().output("%9", "elsewhere");
    setup.tmux.client().output("%0", "!");
    eventually("more of it", || tab.text().ends_with("hello\r\n!")).await;
}

#[tokio::test(start_paused = true)]
async fn types_into_the_pane_byte_for_byte_a_few_hundred_to_a_command() {
    let setup = setup();
    setup.tmux.add_plain_session("work");
    let terminal = setup.attached(ask()).await;
    terminal.write(b"ls -l\r");
    terminal.write("café \x1b[A".as_bytes());
    let pasted = vec![0x61u8; 600];
    terminal.write(&pasted);
    terminal.drain().await;
    let keys = setup.tmux.with(|state| state.keys.clone());
    assert!(keys.iter().all(|(pane, _)| pane == "%0"));
    let typed: Vec<u8> = keys.iter().flat_map(|(_, bytes)| bytes.clone()).collect();
    let mut wanted = "ls -l\rcafé \x1b[A".as_bytes().to_vec();
    wanted.extend(&pasted);
    assert_eq!(typed, wanted);
    let lengths: Vec<usize> = keys[2..].iter().map(|(_, bytes)| bytes.len()).collect();
    assert_eq!(lengths, [256, 256, 88]);
    assert!(
        setup
            .lines()
            .contains(&"send-keys -H -t '%0' 6c 73 20 2d 6c 0d".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn tells_the_tab_the_size_tmux_gives_the_pane_when_another_client_decides_it() {
    let setup = setup();
    setup.tmux.add_plain_session("work");
    setup.tmux.with(|state| state.follows = false);
    let terminal = setup
        .attached(TmuxAttachOptions {
            cols: 120,
            rows: 40,
            ..ask()
        })
        .await;
    let tab = watch(&terminal);
    assert_eq!(tab.size(), Some((80, 24)));
    // The other client lets go: the pane takes the size the tab asked for, and the tab
    // hears of it.
    setup.tmux.with(|state| state.follows = true);
    terminal.resize(100, 30);
    eventually("the size it asked for", || tab.size() == Some((100, 30))).await;
    // A size it is refused again is answered with the size the pane keeps.
    setup.tmux.with(|state| state.follows = false);
    let told = tab.sizes().len();
    terminal.resize(140, 50);
    eventually("an answer", || tab.sizes().len() > told).await;
    assert_eq!(tab.size(), Some((100, 30)));
}

#[tokio::test(start_paused = true)]
async fn shares_one_client_among_the_tabs_of_a_session_and_detaches_with_the_last_of_them() {
    let setup = setup();
    let session = setup
        .tmux
        .add_session("work", vec![vec![FakePane::new()], vec![FakePane::new()]]);
    let first = setup.attached(pane_of(&session, "%0")).await;
    let second = setup.attached(pane_of(&session, "%1")).await;
    assert_eq!(setup.opened(), 1);
    // While a client is attached it is asked for the list: no command is started on the
    // host.
    let probes = setup.tmux.probed("tmux-list");
    let reading = setup.hosts.read(&setup.host, MaxAge::Fresh).await;
    let environment = reading.environment.expect("a tmux");
    assert_eq!(environment.sessions[0].windows.len(), 2);
    assert_eq!(setup.tmux.probed("tmux-list"), probes);

    first.close();
    assert_eq!(setup.tmux.clients().len(), 1);
    setup.tmux.client().output("%1", "still here");
    let tab = watch(&second);
    eventually("the other tab's output", || {
        tab.text().contains("still here")
    })
    .await;
    second.close();
    eventually("the client to detach", || setup.tmux.clients().is_empty()).await;
    // The session runs on, and the next tab starts a client of its own.
    assert_eq!(setup.sessions(), 1);
    let _third = setup.attached(pane_of(&session, "%0")).await;
    assert_eq!(setup.opened(), 2);
}

#[tokio::test(start_paused = true)]
async fn gives_the_panes_of_one_window_the_sizes_their_tabs_have_side_by_side() {
    let setup = setup();
    let session = setup.tmux.add_session(
        "work",
        vec![vec![FakePane::new().cols(40), FakePane::new().cols(39)]],
    );
    let left = setup
        .attached(TmuxAttachOptions {
            cols: 60,
            rows: 30,
            ..pane_of(&session, "%0")
        })
        .await;
    let right = setup
        .attached(TmuxAttachOptions {
            cols: 50,
            rows: 30,
            ..pane_of(&session, "%1")
        })
        .await;
    let (left, right) = (watch(&left), watch(&right));
    eventually("both sizes", || {
        left.size() == Some((60, 30)) && right.size() == Some((50, 30))
    })
    .await;
    assert!(
        setup
            .lines()
            .contains(&"refresh-client -C '@0:111x30'".to_owned())
    );
}

#[tokio::test(start_paused = true)]
async fn ends_the_tab_of_a_pane_that_was_closed_on_the_server_and_leaves_the_others() {
    let setup = setup();
    let session = setup
        .tmux
        .add_session("work", vec![vec![FakePane::new()], vec![FakePane::new()]]);
    let kept = setup.attached(pane_of(&session, "%0")).await;
    let closed = setup.attached(pane_of(&session, "%1")).await;
    let tab = watch(&closed);
    setup.tmux.close_pane("%1");
    eventually("the tab to end", || tab.closed()).await;
    assert_eq!(closed.ending(), Some(TerminalEnding::completed()));
    assert!(!watch(&kept).closed());
    assert_eq!(setup.tmux.clients().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn says_that_the_session_has_ended_when_tmux_ends_the_client_with_it() {
    let setup = setup();
    let session = setup.tmux.add_plain_session("work");
    let terminal = setup.attached(ask()).await;
    let tab = watch(&terminal);
    setup.tmux.end_session(&session);
    eventually("the tab to end", || tab.closed()).await;
    let ending = terminal.ending().expect("an ending");
    assert_eq!(ending.reason, EndingReason::Completed);
    let message = ending.message.expect("a message").to_lowercase();
    assert!(message.contains("session has ended"), "{message}");
}

#[tokio::test(start_paused = true)]
async fn tells_a_session_that_ended_from_a_client_that_another_one_detached() {
    let setup = setup();
    setup.tmux.add_plain_session("work");
    let terminal = setup.attached(ask()).await;
    let tab = watch(&terminal);
    setup
        .tmux
        .client()
        .exit(Some("detached (from session work)"));
    eventually("the tab to end", || tab.closed()).await;
    let ending = terminal.ending().expect("an ending");
    assert_eq!(ending.reason, EndingReason::Disconnected);
    assert_eq!(
        ending.message.as_deref(),
        Some("tmux detached this window: detached (from session work).")
    );
}

#[tokio::test(start_paused = true)]
async fn says_that_the_connection_is_gone_when_the_client_breaks_off_or_its_host_is_forgotten() {
    let setup = setup();
    setup.tmux.add_plain_session("work");
    let dropped = setup.attached(ask()).await;
    let tab = watch(&dropped);
    setup.tmux.client().drop_stream();
    eventually("the tab to end", || tab.closed()).await;
    let ending = dropped.ending().expect("an ending");
    assert_eq!(ending.reason, EndingReason::Disconnected);
    assert_eq!(
        ending.message.as_deref(),
        Some("The connection to tmux closed.")
    );

    let forgotten = setup.attached(ask()).await;
    let other = watch(&forgotten);
    setup
        .hosts
        .forget("conn-1", Some("The connection to the host closed."));
    eventually("the other tab to end", || other.closed()).await;
    assert_eq!(
        forgotten.ending(),
        Some(TerminalEnding {
            reason: EndingReason::Disconnected,
            code: None,
            message: Some("The connection to the host closed.".to_owned()),
        })
    );
}

#[tokio::test(start_paused = true)]
async fn follows_a_session_that_is_renamed_while_a_tab_shows_it() {
    let setup = setup();
    let session = setup.tmux.add_plain_session("work");
    let terminal = setup.attached(ask()).await;
    let tab = watch(&terminal);
    let renamed = TmuxAction::RenameSession {
        session: id(&session),
        name: "deploys".to_owned(),
    };
    setup.hosts.act(&setup.host, &renamed).await;
    let told = TmuxTerminalNotice::Renamed {
        name: "deploys".to_owned(),
    };
    eventually("the new name", || tab.notices().contains(&told)).await;
    assert_eq!(terminal.session_name().as_deref(), Some("deploys"));
}

#[tokio::test(start_paused = true)]
async fn tells_a_tab_the_folder_its_pane_is_in_and_follows_the_pane_from_one_to_the_next() {
    let setup = setup();
    let session = setup.tmux.add_session(
        "work",
        vec![vec![
            FakePane::new().cwd("/home/alice"),
            FakePane::new().cwd("/var/log"),
        ]],
    );
    let terminal = setup.attached(pane_of(&session, "%0")).await;
    let tab = watch(&terminal);
    let cwd = |pane: &str, cwd: &str| {
        setup
            .tmux
            .with(|state| state.pane(pane).cwd = Some(cwd.to_owned()));
    };
    // Where the pane is when the tab attaches: no shell has to report it.
    eventually("the folder it is in", || tab.folders() == ["/home/alice"]).await;
    assert!(
        setup
            .lines()
            .contains(&"refresh-client -B 'muxus-folder:%*:#{pane_current_path}'".to_owned())
    );

    // tmux tells every pane's folder at its first look: nothing new to this tab.
    setup.tmux.look();
    // A name may hold what tmux divides its own words by.
    cwd("%0", "/srv/app : a|b");
    cwd("%1", "/etc");
    setup.tmux.look();
    eventually("the next folder", || {
        tab.folders().last().map(String::as_str) == Some("/srv/app : a|b")
    })
    .await;
    assert_eq!(tab.folders().len(), 2);

    // tmux cannot always tell, as with a program of another user: the folder it last named
    // stands.
    cwd("%0", "");
    setup.tmux.look();
    cwd("%0", "/srv/app : a|b");
    setup.tmux.look();
    cwd("%0", "/tmp");
    setup.tmux.look();
    eventually("the last folder", || {
        tab.folders().last().map(String::as_str) == Some("/tmp")
    })
    .await;
    assert_eq!(tab.folders().len(), 3);
}

#[tokio::test(start_paused = true)]
async fn keeps_the_newest_folder_for_a_tab_that_listens_later_and_each_tab_of_a_pane_hears_its_own()
{
    let setup = setup();
    let session = setup
        .tmux
        .add_session("work", vec![vec![FakePane::new().cwd("/home/alice")]]);
    let early = setup.attached(pane_of(&session, "%0")).await;
    eventually("the folders to be watched", || {
        setup
            .lines()
            .iter()
            .any(|line| line.contains("muxus-folder"))
    })
    .await;
    let cwd = |cwd: &str| {
        setup
            .tmux
            .with(|state| state.pane("%0").cwd = Some(cwd.to_owned()));
    };
    cwd("/srv/app");
    setup.tmux.look();
    cwd("/srv/app/src");
    setup.tmux.look();
    // Read by the link before anything listens to the tab.
    tokio::time::sleep(Duration::from_millis(20)).await;
    let late = setup.attached(pane_of(&session, "%0")).await;
    assert_eq!(watch(&early).folders(), ["/srv/app/src"]);
    let second = watch(&late);
    eventually("the later tab's folder", || {
        second.folders() == ["/srv/app/src"]
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn starts_the_session_a_tab_asks_for_once_however_often_the_tab_asks() {
    let setup = setup();
    let own = |key: &str| TmuxAttachOptions {
        start_key: Some(key.to_owned()),
        session_name: Some("deploys".to_owned()),
        ..ask()
    };
    let first = setup.attached(own("tab-1")).await;
    assert_eq!(first.session_name().as_deref(), Some("deploys"));
    assert_eq!(first.session_id(), id("$0"));
    let started = setup.tmux.with(|state| state.sessions[0].clone());
    assert_eq!(
        (started.name.as_str(), started.start_key.as_deref()),
        ("deploys", Some("tab-1"))
    );
    // The size of the tab, from its first line on.
    assert_eq!(setup.pane_size("%0"), (90, 25));
    // The tab's socket was lost before it heard which session it got: it asks again.
    let again = setup.attached(own("tab-1")).await;
    assert_eq!(again.session_id(), first.session_id());
    assert_eq!(setup.sessions(), 1);
    // Another tab that wants a session of its own gets one, which tmux names itself.
    let other = setup.attached(own("tab-2")).await;
    assert_eq!(other.session_id(), id("$1"));
    assert_eq!(setup.sessions(), 2);
}

#[tokio::test(start_paused = true)]
async fn attaches_to_the_first_session_there_is_at_the_pane_in_focus() {
    let setup = setup();
    setup
        .tmux
        .add_session("first", vec![vec![FakePane::new(), FakePane::new()]]);
    setup.tmux.add_plain_session("second");
    let terminal = setup.attached(ask()).await;
    assert_eq!(terminal.session_id(), id("$0"));
    assert_eq!(terminal.block_id(), id("%0"));
    assert_eq!(terminal.session_name().as_deref(), Some("first"));
}

fn gone(result: Result<TmuxTerminal, TmuxAttachError>) -> (TmuxGoneWhat, String) {
    match result {
        Err(TmuxAttachError::Gone(gone)) => (gone.what, gone.message),
        Err(other) => panic!("not gone: {other}"),
        Ok(_) => panic!("attached"),
    }
}

#[tokio::test(start_paused = true)]
async fn finds_a_session_by_its_name_when_its_id_is_from_before_a_restart() {
    let setup = setup();
    setup.tmux.add_plain_session("scratch");
    setup.tmux.add_plain_session("work");
    let before = |create: bool| TmuxAttachOptions {
        session_id: Some("1796700000$0".to_owned()),
        block_id: Some("1796700000%0".to_owned()),
        session_name: Some("work".to_owned()),
        create,
        ..ask()
    };
    // Not $0 of the server that runs now. Its pane is not the one the tab showed, and
    // nobody asked for a new one.
    let (what, _) = gone(setup.attach(before(false)).await);
    assert_eq!(what, TmuxGoneWhat::Terminal);
    let terminal = setup.attached(before(true)).await;
    // Never a pane somebody else may have open: a new window in the session of that name.
    assert_eq!(terminal.session_id(), id("$1"));
    assert_eq!(terminal.block_id(), id("%2"));
    assert_eq!(setup.windows(1), 2);
    assert_eq!(setup.windows(0), 1);
}

#[tokio::test(start_paused = true)]
async fn gives_a_pane_that_was_split_off_and_the_one_it_was_split_from_the_sizes_of_their_tabs() {
    let setup = setup();
    let session = setup.tmux.add_plain_session("work");
    let sized = |block: &str, cols: u32| TmuxAttachOptions {
        session_id: Some(id(&session)),
        block_id: Some(block.to_owned()),
        cols,
        rows: 30,
        ..ask()
    };
    let left = setup.attached(sized(&id("%0"), 121)).await;
    let left = watch(&left);
    let split = TmuxAction::Split {
        session: id(&session),
        block: id("%0"),
        direction: SplitSide::Right,
    };
    let made = setup.hosts.act(&setup.host, &split).await.made;
    assert_eq!(
        made,
        Some(TmuxMade {
            session: id("$0"),
            block: Some(id("%1")),
            name: None,
        })
    );
    // The tab of the pane that was halved hears of it.
    eventually("the halved pane's size", || left.size() == Some((60, 30))).await;
    // The split is the session's: a list read through the attached client shows it.
    let reading = setup.hosts.read(&setup.host, MaxAge::Fresh).await;
    let window = &reading.environment.expect("a tmux").sessions[0].windows[0];
    let Some(SessionLayout::Split {
        direction,
        first,
        second,
        ..
    }) = &window.layout
    else {
        panic!("a split");
    };
    assert_eq!(*direction, LayoutDirection::Horizontal);
    assert_eq!(first.terminals(), [id("%0")]);
    assert_eq!(second.terminals(), [id("%1")]);
    let right = setup.attached(sized(&id("%1"), 60)).await;
    assert_eq!(watch(&right).size(), Some((60, 30)));
    assert_eq!(setup.opened(), 1);
}

#[tokio::test(start_paused = true)]
async fn starts_nothing_for_a_tab_nobody_asked_for_and_says_what_is_gone() {
    let setup = setup();
    setup.tmux.add_plain_session("scratch");
    let came_back = |session: &str, name: Option<&str>, block: Option<String>| TmuxAttachOptions {
        session_id: Some(session.to_owned()),
        session_name: name.map(str::to_owned),
        block_id: block,
        create: false,
        ..ask()
    };
    let (what, _) = gone(setup.attach(came_back("1796700000$4", None, None)).await);
    assert_eq!(what, TmuxGoneWhat::Session);
    let (what, message) = gone(
        setup
            .attach(came_back("1796700000$4", Some("work"), None))
            .await,
    );
    assert_eq!(what, TmuxGoneWhat::Session);
    assert!(message.contains("session work has ended"), "{message}");
    let (what, _) = gone(
        setup
            .attach(came_back(&id("$0"), None, Some(id("%7"))))
            .await,
    );
    assert_eq!(what, TmuxGoneWhat::Terminal);
    assert_eq!(setup.sessions(), 1);
    assert_eq!(setup.windows(0), 1);
}

#[tokio::test(start_paused = true)]
async fn opens_a_new_window_in_place_of_a_pane_that_is_gone_and_a_new_session_under_the_name_of_one_that_ended()
 {
    let setup = setup();
    setup.tmux.add_plain_session("scratch");
    let window = setup.attached(pane_of("$0", "%7")).await;
    assert_eq!(window.block_id(), id("%1"));
    assert_eq!(setup.windows(0), 2);
    let session = setup
        .attached(TmuxAttachOptions {
            session_id: Some("1796700000$4".to_owned()),
            session_name: Some("work".to_owned()),
            ..ask()
        })
        .await;
    assert_eq!(session.session_id(), id("$1"));
    assert_eq!(session.session_name().as_deref(), Some("work"));
}

fn refused(result: Result<TmuxTerminal, TmuxAttachError>) -> TmuxError {
    match result {
        Err(TmuxAttachError::Tmux(error)) => error,
        Err(other) => panic!("not tmux's: {other}"),
        Ok(_) => panic!("attached"),
    }
}

#[tokio::test(start_paused = true)]
async fn attaches_nowhere_without_a_way_to_start_a_client_or_to_a_tmux_that_is_too_old() {
    let setup = setup();
    setup.tmux.add_plain_session("work");
    let closed = TmuxHost {
        key: setup.host.key.clone(),
        run: setup.host.run.clone(),
        open: None,
    };
    let plain = TmuxAttachOptions {
        cols: 80,
        rows: 24,
        ..ask()
    };
    let no_way = refused(setup.hosts.attach(&closed, &plain).await);
    assert_eq!(no_way.code, TmuxErrorCode::NotSupported);
    setup
        .tmux
        .with(|state| state.version = "tmux 3.1c".to_owned());
    let old = refused(setup.attach(ask()).await);
    assert_eq!(old.code, TmuxErrorCode::NotSupported);
    assert!(old.message.contains("3.2 or newer"), "{}", old.message);
    setup.tmux.with(|state| state.installed = false);
    assert_eq!(
        refused(setup.attach(ask()).await).code,
        TmuxErrorCode::NotFound
    );
}
