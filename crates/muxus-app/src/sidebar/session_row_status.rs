//! What the status column of a row beneath a host says: a tab's connection, or what the
//! programs in a kept terminal report about themselves.
//! Port of `client/src/components/sidebar/session-row-status.ts`. The icon and the colour
//! are named here and drawn by the views.

use std::collections::HashMap;

use muxus_core::tmux::{ProgramStatus, TmuxPane};
use muxus_term::program_status::{
    ProgramBlockedKind, ProgramState, ProgramStatusRecord, summarize_program_status,
};

use crate::features::tmux::names::{most_urgent, status_hint};
use crate::hosts::sidebar_sessions::HostSessionRow;
use crate::state::program_status::TabProgramStatus;
use crate::state::tab_state::TabStatus;

/// What the programs in the tabs of a window reported, by tab: the `byTab` of the store in
/// `client/src/state/program-status.ts`.
pub type TabReports = HashMap<String, TabProgramStatus>;

/// The icon of a row's status (`SessionStatus.icon`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatusIcon {
    Terminal,
    Connecting,
    Offline,
    Unlinked,
    Clock,
    Working,
    Permission,
    Question,
    Auth,
    Waiting,
    Done,
    Failed,
}

/// The colour of a row's status, by what it means (`SessionStatus.color`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StatusColor {
    Warning,
    Info,
    Success,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionStatus {
    pub icon: StatusIcon,
    pub label: Option<String>,
    pub hint: Option<String>,
    pub color: Option<StatusColor>,
    /// 0 to 100, where a program that works says how far it is.
    pub progress: Option<f64>,
}

impl SessionStatus {
    fn of(icon: StatusIcon) -> Self {
        Self {
            icon,
            label: None,
            hint: None,
            color: None,
            progress: None,
        }
    }

    fn said(icon: StatusIcon, color: StatusColor, label: &str) -> Self {
        Self {
            label: Some(label.to_owned()),
            color: Some(color),
            ..Self::of(icon)
        }
    }

    /// A terminal that is open and reports nothing (`OPEN`).
    fn open() -> Self {
        Self::of(StatusIcon::Terminal)
    }

    /// A kept terminal no tab of this window shows (`DETACHED`).
    fn detached() -> Self {
        Self {
            hint: Some("Detached".to_owned()),
            ..Self::of(StatusIcon::Unlinked)
        }
    }
}

fn program_status(report: &ProgramStatus) -> Option<SessionStatus> {
    use StatusColor::{Error, Info, Success, Warning};
    let hint = status_hint(Some(report));
    let status = match report.state.as_str() {
        "blocked" => match report.kind.as_deref() {
            Some("permission") => {
                SessionStatus::said(StatusIcon::Permission, Warning, "Needs approval")
            }
            Some("question") => SessionStatus::said(StatusIcon::Question, Warning, "Needs input"),
            Some("auth") => SessionStatus::said(StatusIcon::Auth, Warning, "Sign in"),
            _ => SessionStatus::said(StatusIcon::Waiting, Warning, "Waiting for you"),
        },
        "working" => {
            let label = match report.progress {
                // `Math.round`, which rounds a half up.
                Some(progress) => format!("Working {}%", (progress + 0.5).floor()),
                None => "Working".to_owned(),
            };
            SessionStatus {
                progress: report.progress,
                ..SessionStatus::said(StatusIcon::Working, Info, &label)
            }
        }
        "done" => SessionStatus::said(StatusIcon::Done, Success, "Done"),
        "error" => SessionStatus::said(StatusIcon::Failed, Error, "Failed"),
        _ => return None,
    };
    Some(SessionStatus { hint, ..status })
}

/// A report of a tab's own terminal, in the words a server reports in.
fn reported(record: ProgramStatusRecord) -> ProgramStatus {
    ProgramStatus {
        state: match record.state {
            ProgramState::Idle => "idle",
            ProgramState::Working => "working",
            ProgramState::Blocked => "blocked",
            ProgramState::Done => "done",
            ProgramState::Error => "error",
        }
        .to_owned(),
        kind: record.kind.map(|kind| {
            match kind {
                ProgramBlockedKind::Permission => "permission",
                ProgramBlockedKind::Question => "question",
                ProgramBlockedKind::Auth => "auth",
            }
            .to_owned()
        }),
        app: record.app,
        title: record.title,
        message: record.msg,
        progress: record.progress.map(f64::from),
    }
}

/// A terminal can report directly even when its tmux server doesn't retain program status.
fn tab_report(tab: Option<&TabProgramStatus>) -> Option<ProgramStatus> {
    let tab = tab?;
    summarize_program_status(&tab.records, tab.unseen).map(reported)
}

/// What stands in for a terminal where only its report counts.
fn reporting(status: Option<ProgramStatus>) -> TmuxPane {
    TmuxPane {
        id: String::new(),
        label: String::new(),
        named: None,
        title: None,
        titled: None,
        process: None,
        cwd: None,
        columns: None,
        rows: None,
        status,
    }
}

/// Expanded groups leave the status to each terminal. Folded groups show the most urgent
/// report.
pub fn session_row_status(
    row: &HostSessionRow,
    expanded: bool,
    by_tab: &TabReports,
) -> Option<SessionStatus> {
    let (live, detached, report) = match row {
        HostSessionRow::Tab {
            tab_id,
            status,
            failure,
            ..
        } => {
            return match status {
                TabStatus::Connecting => Some(SessionStatus::said(
                    StatusIcon::Connecting,
                    StatusColor::Warning,
                    "Connecting…",
                )),
                TabStatus::Interrupted => Some(SessionStatus {
                    hint: failure.clone(),
                    ..SessionStatus::said(StatusIcon::Unlinked, StatusColor::Warning, "Interrupted")
                }),
                TabStatus::Closed => Some(SessionStatus {
                    label: Some("Disconnected".to_owned()),
                    hint: failure.clone(),
                    ..SessionStatus::of(StatusIcon::Offline)
                }),
                TabStatus::Connected => Some(
                    tab_report(by_tab.get(tab_id))
                        .and_then(|report| program_status(&report))
                        .unwrap_or_else(SessionStatus::open),
                ),
                // A tab without a session is no row beneath a host.
                TabStatus::Idle => None,
            };
        }
        HostSessionRow::KeptSession { .. } if expanded => return None,
        HostSessionRow::KeptSession {
            terminals,
            tab_ids,
            fallback_tab_ids,
            live,
            ..
        } => {
            // A tab report must not override its pane's server report when folding.
            let extra: Vec<TmuxPane> = fallback_tab_ids
                .iter()
                .map(|id| reporting(tab_report(by_tab.get(id))))
                .collect();
            let report = most_urgent(terminals.iter().chain(&extra)).cloned();
            (*live, tab_ids.is_empty(), report)
        }
        HostSessionRow::KeptTerminal {
            terminal,
            tab_id,
            live,
            ..
        } => {
            let report = terminal.status.clone().or_else(|| {
                tab_id
                    .as_deref()
                    .and_then(|tab_id| tab_report(by_tab.get(tab_id)))
            });
            (*live, tab_id.is_none(), report)
        }
    };
    if !live {
        return Some(SessionStatus {
            label: Some("Last seen".to_owned()),
            ..SessionStatus::of(StatusIcon::Clock)
        });
    }
    if let Some(status) = report.as_ref().and_then(program_status) {
        return Some(status);
    }
    if detached {
        return Some(SessionStatus::detached());
    }
    match row {
        HostSessionRow::KeptSession { terminals, .. } if terminals.len() > 1 => None,
        _ => Some(SessionStatus::open()),
    }
}

#[cfg(test)]
mod tests {
    use muxus_core::tmux::SessionServer;

    use super::*;
    use crate::hosts::sidebar_sessions::fixtures::{
        attached, build, listing, listing_with, rows_of, session, session_of, tab, terminal,
    };
    use crate::hosts::sidebar_sessions::{KeptLink, KeptLinkState};

    const BUILD: &str = "ssh:build-01";

    type Reports = TabReports;

    fn status_of(row: &HostSessionRow, expanded: bool, reports: &Reports) -> Option<SessionStatus> {
        session_row_status(row, expanded, reports)
    }

    fn report(state: &str, kind: Option<&str>, progress: Option<f64>) -> ProgramStatus {
        ProgramStatus {
            state: state.into(),
            kind: kind.map(Into::into),
            app: None,
            title: None,
            message: None,
            progress,
        }
    }

    fn reporting_terminal(id: &str, status: ProgramStatus) -> TmuxPane {
        TmuxPane {
            status: Some(status),
            ..terminal(id)
        }
    }

    /// A tab whose program asks whether it may run the tests.
    fn request() -> TabProgramStatus {
        TabProgramStatus {
            unseen: false,
            records: vec![ProgramStatusRecord {
                kind: Some(ProgramBlockedKind::Permission),
                msg: Some("Run tests?".into()),
                seq: 1,
                ..ProgramStatusRecord::new("", ProgramState::Blocked)
            }],
        }
    }

    fn reports(tab_id: &str, status: TabProgramStatus) -> Reports {
        HashMap::from([(tab_id.to_owned(), status)])
    }

    /// The row of a tab, in another state of its connection.
    fn tab_in(row: &HostSessionRow, to: TabStatus, why: Option<&str>) -> HostSessionRow {
        let mut row = row.clone();
        if let HostSessionRow::Tab {
            status, failure, ..
        } = &mut row
        {
            *status = to;
            *failure = why.map(Into::into);
        }
        row
    }

    fn icon_of(status: Option<SessionStatus>) -> Option<StatusIcon> {
        status.map(|status| status.icon)
    }

    fn label_of(status: Option<SessionStatus>) -> Option<String> {
        status.and_then(|status| status.label)
    }

    // tests/unit/client/sidebar-sessions.test.ts: sidebar status icons and labels

    #[test]
    fn uses_the_tab_report_only_while_connected_retaining_the_interruption_reason() {
        let built = rows_of(BUILD, None, &[tab("t", BUILD)]);
        let row = &built.rows[0].row;
        assert!(matches!(row, HostSessionRow::Tab { .. }));
        assert_eq!(
            status_of(row, false, &Reports::new()),
            Some(SessionStatus::of(StatusIcon::Terminal))
        );
        let reports = reports("t", request());
        assert_eq!(
            status_of(row, false, &reports),
            Some(SessionStatus {
                icon: StatusIcon::Permission,
                label: Some("Needs approval".into()),
                hint: Some("Waiting for your permission: Run tests?".into()),
                color: Some(StatusColor::Warning),
                progress: None,
            })
        );
        assert_eq!(
            status_of(&tab_in(row, TabStatus::Connecting, None), false, &reports),
            Some(SessionStatus {
                icon: StatusIcon::Connecting,
                label: Some("Connecting…".into()),
                hint: None,
                color: Some(StatusColor::Warning),
                progress: None,
            })
        );
        assert_eq!(
            status_of(&tab_in(row, TabStatus::Closed, None), false, &reports),
            Some(SessionStatus {
                label: Some("Disconnected".into()),
                ..SessionStatus::of(StatusIcon::Offline)
            })
        );
        assert_eq!(
            status_of(
                &tab_in(row, TabStatus::Interrupted, Some("Network down")),
                false,
                &reports
            ),
            Some(SessionStatus {
                icon: StatusIcon::Unlinked,
                label: Some("Interrupted".into()),
                hint: Some("Network down".into()),
                color: Some(StatusColor::Warning),
                progress: None,
            })
        );
    }

    #[test]
    fn distinguishes_what_a_blocked_program_waits_for() {
        for (kind, icon, label) in [
            (Some("permission"), StatusIcon::Permission, "Needs approval"),
            (Some("question"), StatusIcon::Question, "Needs input"),
            (Some("auth"), StatusIcon::Auth, "Sign in"),
            (None, StatusIcon::Waiting, "Waiting for you"),
        ] {
            let work = session_of(
                "work",
                vec![reporting_terminal("t", report("blocked", kind, None))],
            );
            let kept = listing(&build(), &[work]);
            let built = rows_of(BUILD, Some(&kept), &[]);
            let status = status_of(&built.rows[0].row, false, &Reports::new()).expect("a status");
            assert_eq!(
                (status.icon, status.label.as_deref(), status.color),
                (icon, Some(label), Some(StatusColor::Warning)),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn moves_the_most_urgent_status_to_the_folded_session_and_ignores_stale_reports() {
        let mut work = session_of(
            "work",
            vec![
                reporting_terminal("one", report("working", None, Some(64.0))),
                terminal("two"),
                terminal("three"),
            ],
        );
        work.server = Some(SessionServer::Tmux);
        let kept = listing(&build(), std::slice::from_ref(&work));
        let tabs = [
            attached("one", BUILD, &work.id, Some("block:one")),
            attached("t", BUILD, &work.id, Some("block:two")),
        ];
        let built = rows_of(BUILD, Some(&kept), &tabs);
        let node = &built.rows[0];
        assert!(matches!(node.row, HostSessionRow::KeptSession { .. }));
        let reports_of_t = reports("t", request());
        assert_eq!(status_of(&node.row, true, &reports_of_t), None);
        assert_eq!(
            icon_of(status_of(&node.row, false, &reports_of_t)),
            Some(StatusIcon::Permission)
        );
        // A report from the server supersedes an old request from that same pane.
        let working = status_of(&node.row, false, &reports("one", request())).expect("a status");
        assert_eq!(
            (working.icon, working.progress, working.label.as_deref()),
            (StatusIcon::Working, Some(64.0), Some("Working 64%"))
        );
        let mut last_seen = node.row.clone();
        if let HostSessionRow::KeptSession { live, .. } = &mut last_seen {
            *live = false;
        }
        assert_eq!(
            icon_of(status_of(&last_seen, false, &reports_of_t)),
            Some(StatusIcon::Clock)
        );
        assert_eq!(
            icon_of(status_of(&node.children[1].row, false, &reports_of_t)),
            Some(StatusIcon::Permission)
        );
        assert_eq!(
            status_of(&node.children[2].row, false, &reports_of_t),
            Some(SessionStatus {
                hint: Some("Detached".into()),
                ..SessionStatus::of(StatusIcon::Unlinked)
            })
        );
    }

    #[test]
    fn keeps_failures_ahead_of_completion_and_restores_the_terminal_after_a_tab_result_is_seen() {
        let work = session_of(
            "work",
            vec![
                reporting_terminal("one", report("done", None, None)),
                reporting_terminal("two", report("error", None, None)),
            ],
        );
        let kept = listing(&build(), &[work]);
        let built = rows_of(BUILD, Some(&kept), &[tab("t", BUILD)]);
        let none = Reports::new();
        assert_eq!(
            label_of(status_of(&built.rows[0].row, false, &none)).as_deref(),
            Some("Failed")
        );
        assert_eq!(
            label_of(status_of(&built.rows[0].children[0].row, false, &none)).as_deref(),
            Some("Done")
        );
        let finished = |unseen: bool| {
            reports(
                "t",
                TabProgramStatus {
                    unseen,
                    records: vec![ProgramStatusRecord {
                        seq: 2,
                        ..ProgramStatusRecord::new("", ProgramState::Done)
                    }],
                },
            )
        };
        assert_eq!(
            icon_of(status_of(&built.rows[1].row, false, &finished(true))),
            Some(StatusIcon::Done)
        );
        assert_eq!(
            icon_of(status_of(&built.rows[1].row, false, &finished(false))),
            Some(StatusIcon::Terminal)
        );
    }

    // The branches the TypeScript tests leave out.

    /// The status of a session with one terminal that reports `status`, shown in a tab.
    fn shown(status: ProgramStatus) -> SessionStatus {
        let work = session_of("work", vec![reporting_terminal("work", status)]);
        let kept = listing(&build(), std::slice::from_ref(&work));
        let tabs = [attached("t", BUILD, &work.id, Some("block:work"))];
        let built = rows_of(BUILD, Some(&kept), &tabs);
        status_of(&built.rows[0].row, false, &Reports::new()).expect("a status")
    }

    #[test]
    fn says_how_far_a_working_program_is_when_it_says() {
        assert_eq!(
            shown(report("working", None, None)),
            SessionStatus {
                icon: StatusIcon::Working,
                label: Some("Working".into()),
                hint: None,
                color: Some(StatusColor::Info),
                progress: None,
            }
        );
        // Rounded the way the TypeScript build rounds: a half goes up.
        let half = shown(report("working", None, Some(64.5)));
        assert_eq!(half.label.as_deref(), Some("Working 65%"));
        assert_eq!(half.progress, Some(64.5));
        assert_eq!(
            shown(report("working", None, Some(0.0))).label.as_deref(),
            Some("Working 0%")
        );
    }

    #[test]
    fn colours_a_result_by_how_it_ended_and_says_more_in_the_hint() {
        let done = ProgramStatus {
            title: Some("Build".into()),
            ..report("done", None, None)
        };
        assert_eq!(
            shown(done),
            SessionStatus {
                icon: StatusIcon::Done,
                label: Some("Done".into()),
                hint: Some("Build".into()),
                color: Some(StatusColor::Success),
                progress: None,
            }
        );
        let failed = ProgramStatus {
            message: Some("2 tests failed".into()),
            ..report("error", None, None)
        };
        assert_eq!(
            shown(failed),
            SessionStatus {
                icon: StatusIcon::Failed,
                label: Some("Failed".into()),
                hint: Some("2 tests failed".into()),
                color: Some(StatusColor::Error),
                progress: None,
            }
        );
    }

    #[test]
    fn shows_a_terminal_for_a_program_that_reports_nothing_to_show() {
        for state in ["idle", "something new"] {
            assert_eq!(
                shown(report(state, None, None)),
                SessionStatus::of(StatusIcon::Terminal),
                "{state}"
            );
        }
    }

    #[test]
    fn a_kept_session_says_whether_a_tab_shows_it() {
        let work = session("work");
        let kept = listing(&build(), std::slice::from_ref(&work));
        let none = Reports::new();
        // No tab of this window shows it.
        let detached = rows_of(BUILD, Some(&kept), &[]);
        assert_eq!(
            status_of(&detached.rows[0].row, false, &none),
            Some(SessionStatus {
                hint: Some("Detached".into()),
                ..SessionStatus::of(StatusIcon::Unlinked)
            })
        );
        // One does: a terminal like any other.
        let tabs = [attached("t", BUILD, &work.id, Some("block:work"))];
        let shown = rows_of(BUILD, Some(&kept), &tabs);
        assert_eq!(
            status_of(&shown.rows[0].row, false, &none),
            Some(SessionStatus::of(StatusIcon::Terminal))
        );
    }

    #[test]
    fn a_folded_session_of_several_terminals_with_nothing_to_report_says_nothing() {
        let work = session_of("work", vec![terminal("one"), terminal("two")]);
        let kept = listing(&build(), std::slice::from_ref(&work));
        let tabs = [attached("t", BUILD, &work.id, Some("block:one"))];
        let built = rows_of(BUILD, Some(&kept), &tabs);
        let none = Reports::new();
        assert_eq!(status_of(&built.rows[0].row, false, &none), None);
        // Its terminals speak for themselves.
        assert_eq!(
            status_of(&built.rows[0].children[0].row, false, &none),
            Some(SessionStatus::of(StatusIcon::Terminal))
        );
        assert_eq!(
            icon_of(status_of(&built.rows[0].children[1].row, false, &none)),
            Some(StatusIcon::Unlinked)
        );
    }

    #[test]
    fn what_was_last_seen_says_so_whatever_it_reported_then() {
        let work = session_of(
            "work",
            vec![
                reporting_terminal("one", report("blocked", None, None)),
                terminal("two"),
            ],
        );
        let kept = listing_with(&build(), &[work], KeptLink::of(KeptLinkState::Offline));
        let built = rows_of(BUILD, Some(&kept), &[]);
        let last_seen = Some(SessionStatus {
            label: Some("Last seen".into()),
            ..SessionStatus::of(StatusIcon::Clock)
        });
        let none = Reports::new();
        assert_eq!(status_of(&built.rows[0].row, false, &none), last_seen);
        assert_eq!(
            status_of(&built.rows[0].children[0].row, false, &none),
            last_seen
        );
        // Unfolded, the session still leaves the status to its terminals.
        assert_eq!(status_of(&built.rows[0].row, true, &none), None);
    }

    #[test]
    fn a_tab_without_a_session_has_no_status() {
        let built = rows_of(BUILD, None, &[tab("t", BUILD)]);
        let idle = tab_in(&built.rows[0].row, TabStatus::Idle, None);
        assert_eq!(status_of(&idle, false, &reports("t", request())), None);
    }
}
