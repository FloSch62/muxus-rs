//! Commands run on a host for their output (the shapes of
//! `server/src/environments/probe-runner.ts` that tmux is read and steered through).
//!
//! Whoever wires this crate up brings the runner: over SSH, on this computer, or in a
//! test. This crate only says which commands, and reads what they printed.

use std::collections::HashMap;
use std::sync::Arc;

use muxus_core::js;

use crate::control::BoxFuture;

/// One command, run without a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub id: String,
    pub argv: Vec<String>,
}

impl Probe {
    pub fn new<S: AsRef<str>>(id: &str, argv: &[S]) -> Self {
        Self {
            id: id.to_owned(),
            argv: argv.iter().map(|word| word.as_ref().to_owned()).collect(),
        }
    }
}

/// What a command gave: the host has no such program, or it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeResult {
    Missing,
    Ran {
        exit_code: i32,
        stdout: String,
        stderr: String,
    },
}

impl ProbeResult {
    pub fn ran(stdout: &str, exit_code: i32, stderr: &str) -> Self {
        ProbeResult::Ran {
            exit_code,
            stdout: stdout.to_owned(),
            stderr: stderr.to_owned(),
        }
    }
}

pub type ProbeResults = HashMap<String, ProbeResult>;

/// Runs commands on one host and gives each one's result under its id. The error says why
/// none of them could be run.
pub type ProbeRun =
    Arc<dyn Fn(Vec<Probe>) -> BoxFuture<Result<ProbeResults, String>> + Send + Sync>;

/// Lines a tool prints beside what it has to say: klog's, and the locale's complaints.
fn noise(line: &str) -> bool {
    if line.starts_with("setlocale:") || line.starts_with("perl: warning:") {
        return true;
    }
    // `E0412 10:20:30`: the level, the day, the time.
    let bytes = line.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    bytes.first().is_some_and(|level| b"IWEF".contains(level))
        && digits(1..5)
        && bytes.get(5) == Some(&b' ')
        && digits(6..8)
        && bytes.get(8) == Some(&b':')
        && digits(9..11)
        && bytes.get(11) == Some(&b':')
        && digits(12..14)
}

/// The tool's own words for why a command failed, kept short enough for one row
/// (`probeFailure`).
pub fn probe_failure(result: Option<&ProbeResult>) -> Option<String> {
    let ProbeResult::Ran {
        exit_code,
        stdout,
        stderr,
    } = result?
    else {
        return None;
    };
    if *exit_code == 0 {
        return None;
    }
    if *exit_code == 124 {
        return Some("did not answer in time".into());
    }
    let source = if stderr.is_empty() { stdout } else { stderr };
    // Tools end with the sentence meant for people.
    let line = source
        .split('\n')
        .map(js::js_trim)
        .rfind(|candidate| !candidate.is_empty() && !noise(candidate))
        .map(|line| {
            let prefixed = line
                .get(..6)
                .is_some_and(|start| start.eq_ignore_ascii_case("error:"));
            if prefixed {
                js::js_trim_start(&line[6..]).to_owned()
            } else {
                line.to_owned()
            }
        })
        .unwrap_or_else(|| format!("exit code {exit_code}"));
    if js::utf16_len(&line) > 240 {
        Some(format!("{}…", js::utf16_prefix(&line, 237)))
    } else {
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_a_command_failed_in_the_tool_s_own_words() {
        assert_eq!(probe_failure(None), None);
        assert_eq!(probe_failure(Some(&ProbeResult::Missing)), None);
        assert_eq!(probe_failure(Some(&ProbeResult::ran("fine", 0, ""))), None);
        assert_eq!(
            probe_failure(Some(&ProbeResult::ran("", 124, ""))).as_deref(),
            Some("did not answer in time")
        );
        assert_eq!(
            probe_failure(Some(&ProbeResult::ran(
                "",
                1,
                "setlocale: LC_ALL: cannot change locale\nError:  lost server\nE0412 10:20:30 noise\n"
            )))
            .as_deref(),
            Some("lost server")
        );
        assert_eq!(
            probe_failure(Some(&ProbeResult::ran("", 3, ""))).as_deref(),
            Some("exit code 3")
        );
        let long = "x".repeat(300);
        let short = probe_failure(Some(&ProbeResult::ran(&long, 1, ""))).expect("a reason");
        assert_eq!(short.chars().count(), 238);
        assert!(short.ends_with('…'));
    }
}
