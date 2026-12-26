//! The title a program gives its terminal (port of `client/src/terminal/program-title.ts`).
//!
//! OSC 0 and OSC 2 set the title of the terminal. Console servers of network labs send the name
//! of the node with it, once, as a client connects; shells set it at every prompt. All of it is
//! untrusted output of the far end.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::program_status::strip_invisible_characters;

/// Longest title kept, in characters. A tab shows far less, its tooltip the rest.
pub const MAX_PROGRAM_TITLE_LENGTH: usize = 256;
/// Titles are taken up at most this often, the last one, so that the title of a command that
/// is over at once never shows.
pub const PROGRAM_TITLE_INTERVAL: Duration = Duration::from_millis(200);

/// `user@host: ~/src`, as a shell's prompt sets it.
static PROMPT_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[^\s@:/]+@([A-Za-z0-9](?:[A-Za-z0-9_.-]*[A-Za-z0-9])?)(?:\s*:|$)")
        .expect("the pattern of a prompt's title is valid")
});

/// What UNetLab's consoles send for a node that was given no name.
const NAMELESS: &str = "Terminal Server";

/// The kind of session a title comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleSession {
    Ssh,
    Telnet,
}

/// A title in one line, without the characters that could disguise it.
pub fn plain_program_title(title: &str) -> String {
    // It can be megabytes long, and only its start can show.
    let mut units = 0;
    let mut start = String::new();
    let mut in_controls = false;
    for c in title.chars() {
        units += c.len_utf16();
        if units > MAX_PROGRAM_TITLE_LENGTH * 4 {
            break;
        }
        if matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}') {
            if !in_controls {
                start.push(' ');
            }
            in_controls = true;
        } else {
            start.push(c);
            in_controls = false;
        }
    }
    strip_invisible_characters(&start)
        .trim()
        .chars()
        .take(MAX_PROGRAM_TITLE_LENGTH)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// The name a title gives the far end: the host of a shell's prompt, without the directory
/// that changes all the time, or over Telnet the title itself, which a console server sets to
/// what the console belongs to. Over SSH any other title is a program's. Empty when the name
/// is taken back, `None` when the title says nothing about the name.
pub fn name_from_title(session: TitleSession, title: &str) -> Option<String> {
    let plain = plain_program_title(title);
    if let Some(host) = PROMPT_TITLE.captures(&plain).and_then(|found| found.get(1)) {
        return Some(host.as_str().to_owned());
    }
    (session == TitleSession::Telnet && plain != NAMELESS).then_some(plain)
}

/// The titles set in a terminal, the last one reported at most every
/// [`PROGRAM_TITLE_INTERVAL`] (`attachProgramTitle`). The owner keeps the timer: it starts one
/// when [`Self::set`] says so, calls [`Self::take`] when it ran out and drops it with
/// [`Self::reset`].
#[derive(Debug, Default)]
pub struct ProgramTitles {
    latest: String,
    waiting: bool,
}

impl ProgramTitles {
    /// A title was set. True when the timer has to be started.
    pub fn set(&mut self, title: impl Into<String>) -> bool {
        self.latest = title.into();
        !std::mem::replace(&mut self.waiting, true)
    }

    /// The timer ran out: the title to report, unless it was forgotten meanwhile.
    pub fn take(&mut self) -> Option<String> {
        std::mem::take(&mut self.waiting).then(|| self.latest.clone())
    }

    /// Forget a title that was not reported yet: the session that set it is gone.
    pub fn reset(&mut self) {
        self.waiting = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Port of tests/unit/client/program-title.test.ts.

    #[test]
    fn is_all_of_it_over_telnet_where_a_console_server_says_what_the_console_belongs_to() {
        assert_eq!(
            name_from_title(TitleSession::Telnet, "R3").as_deref(),
            Some("R3")
        );
        assert_eq!(
            name_from_title(TitleSession::Telnet, "Core switch 1").as_deref(),
            Some("Core switch 1")
        );
    }

    #[test]
    fn is_the_host_of_a_shells_prompt_without_the_directory() {
        for session in [TitleSession::Ssh, TitleSession::Telnet] {
            for title in [
                "alice@web01: ~/src",
                "alice@web01:/etc",
                "alice@web01",
                "alice@web01: make test",
            ] {
                assert_eq!(
                    name_from_title(session, title).as_deref(),
                    Some("web01"),
                    "{title}"
                );
            }
        }
        assert_eq!(
            name_from_title(TitleSession::Ssh, "root@node-1.example.net:~").as_deref(),
            Some("node-1.example.net")
        );
    }

    #[test]
    fn is_in_no_other_title_over_ssh_which_is_a_programs() {
        for title in [
            "",
            "vim",
            "notes.md (~/src) - VIM",
            "~/src",
            "ssh alice@web01",
            "git@host/path",
        ] {
            assert_eq!(name_from_title(TitleSession::Ssh, title), None, "{title}");
        }
    }

    #[test]
    fn is_taken_back_by_an_empty_title_over_telnet_and_not_given_by_unetlabs_placeholder() {
        assert_eq!(
            name_from_title(TitleSession::Telnet, "").as_deref(),
            Some("")
        );
        assert_eq!(
            name_from_title(TitleSession::Telnet, " \t").as_deref(),
            Some("")
        );
        assert_eq!(
            name_from_title(TitleSession::Telnet, "Terminal Server"),
            None
        );
    }

    #[test]
    fn is_one_line_without_invisible_characters_of_a_length_that_can_be_shown() {
        assert_eq!(
            plain_program_title("  R3\r\n\u{202e}gnp.exe\u{200b} "),
            "R3 gnp.exe"
        );
        assert_eq!(
            plain_program_title(&"\u{1f600}".repeat(5000)),
            "\u{1f600}".repeat(MAX_PROGRAM_TITLE_LENGTH)
        );
    }

    /// A terminal whose owner runs the timer, one tick being a tenth of the interval.
    #[derive(Default)]
    struct Followed {
        titles: ProgramTitles,
        timer: Option<u32>,
        seen: Vec<String>,
    }

    impl Followed {
        fn set(&mut self, title: &str) {
            if self.titles.set(title) {
                self.timer = Some(10);
            }
        }

        fn advance(&mut self, ticks: u32) {
            for _ in 0..ticks {
                let Some(left) = self.timer.as_mut() else {
                    return;
                };
                *left -= 1;
                if *left == 0 {
                    self.timer = None;
                    self.seen.extend(self.titles.take());
                }
            }
        }

        fn reset(&mut self) {
            self.timer = None;
            self.titles.reset();
        }
    }

    #[test]
    fn reports_the_last_of_several_at_a_time_also_when_they_never_stop() {
        let mut terminal = Followed::default();
        terminal.set("a");
        terminal.set("b");
        assert!(terminal.seen.is_empty());
        terminal.advance(10);
        assert_eq!(terminal.seen, ["b"]);
        for i in 0..100 {
            terminal.set(&format!("busy {i}"));
            terminal.advance(1);
        }
        assert!(terminal.seen.len() > 5, "{}", terminal.seen.len());
        assert!(terminal.seen.len() < 14, "{}", terminal.seen.len());
    }

    #[test]
    fn drops_what_a_session_that_is_gone_left_behind() {
        let mut terminal = Followed::default();
        terminal.set("R3");
        terminal.reset();
        terminal.advance(50);
        assert!(terminal.seen.is_empty());
        // A timer that was not dropped in time reports nothing either.
        assert_eq!(terminal.titles.take(), None);
        // The next title is followed again.
        terminal.set("R4");
        terminal.advance(10);
        assert_eq!(terminal.seen, ["R4"]);
    }
}
