//! What the Rex section of the Workloads panel says
//! (`client/src/components/environments/RexSection.tsx`, `RexStateIcon.tsx`), and what the
//! hub does about what a line asks for. The client has no unit test of the component: the
//! cases follow what it renders, on the sessions of its capture
//! (`scripts/capture-fakes.mjs`).

use gpui::TestAppContext;
use muxus_core::rex::{RexAction, RexEnvironment, RexSession, SessionServer};
use muxus_core::tmux::TmuxEnvironment;
use serde_json::json;

use super::fixtures::{build, local, session, single, terminal, work};
use super::lab::{Lab, ok};
use crate::features::environments::model::EnvironmentHost;
use crate::features::rex::actions::{RexAnswer, RexQuestion};
use crate::features::rex::section::{
    KeptEnvironment, KeptLine, KeptSection, RexRequest, SectionView, kept_section,
};
use crate::features::rex::sessions::KeptAction;
use crate::features::rex::state_icon::{RexStateMark, rex_state_mark};
use crate::state::workspace_layout::PaneDirection;

/// The sessions of build-01 in the client's capture.
fn demo() -> Vec<RexSession> {
    let alone = |id: &str, label: &str, terminal: serde_json::Value| {
        let mut terminal = terminal;
        terminal["id"] = json!(format!("block:{id}"));
        terminal["label"] = json!("shell");
        session(json!({
            "id": format!("session:{id}"),
            "label": label,
            "windows": [{
                "id": format!("window:{id}"),
                "label": "Window 1",
                "terminals": [terminal],
                "layout": { "terminal": format!("block:{id}") },
            }],
        }))
    };
    vec![
        session(json!({
            "id": "session:release",
            "label": "release-2.15",
            "activeWindow": "window:release",
            "windows": [{
                "id": "window:release",
                "label": "Window 1",
                "focused": "block:b1",
                "terminals": [
                    {
                        "id": "block:b1", "label": "shell", "title": "cargo build --release",
                        "process": "cargo", "cwd": "~/src/edge",
                        "status": { "state": "working", "app": "cargo", "progress": 64 },
                    },
                    {
                        "id": "block:b2", "label": "shell", "title": "ci@build-01: ~/src/edge",
                        "process": "zsh", "cwd": "~/src/edge",
                    },
                    {
                        "id": "block:b3", "label": "shell", "title": "deploy.sh staging",
                        "process": "deploy.sh", "cwd": "~/src/edge",
                        "status": {
                            "state": "blocked", "app": "deploy.sh",
                            "message": "Roll out 2.15.0 to staging?",
                        },
                    },
                ],
                "layout": {
                    "direction": "horizontal",
                    "ratio": 0.5,
                    "first": { "terminal": "block:b1" },
                    "second": {
                        "direction": "vertical",
                        "ratio": 0.5,
                        "first": { "terminal": "block:b2" },
                        "second": { "terminal": "block:b3" },
                    },
                },
            }],
        })),
        alone(
            "nightly",
            "nightly-tests",
            json!({
                "title": "pytest -x tests/integration", "process": "pytest", "cwd": "~/src/edge",
                "status": { "state": "working", "app": "pytest", "progress": 31 },
            }),
        ),
        alone(
            "notes",
            "notes",
            json!({ "title": "runbook.md", "process": "nvim", "cwd": "~/notes" }),
        ),
        alone(
            "logs",
            "logs",
            json!({ "title": "journalctl -fu edge", "process": "journalctl", "cwd": "/var/log" }),
        ),
    ]
}

fn rex(sessions: Vec<RexSession>) -> RexEnvironment {
    RexEnvironment {
        version: Some("1.0.2".into()),
        running: true,
        sessions,
    }
}

fn tmux(sessions: Vec<RexSession>) -> TmuxEnvironment {
    TmuxEnvironment {
        version: Some("3.4".into()),
        sessions: sessions
            .into_iter()
            .map(|session| RexSession {
                server: Some(SessionServer::Tmux),
                ..session
            })
            .collect(),
        unsupported: None,
    }
}

/// The section as the panel would list it, with nothing folded unless `closed` names it.
fn listed_with(
    environment: KeptEnvironment<'_>,
    host: &EnvironmentHost,
    filter: &str,
    hidden: bool,
    closed: &[&str],
) -> Option<KeptSection> {
    let is_open = |key: &str, fallback: bool| fallback && !closed.contains(&key);
    kept_section(
        environment,
        &SectionView {
            host,
            filter,
            hidden,
            is_open: &is_open,
        },
    )
}

fn listed(environment: KeptEnvironment<'_>, host: &EnvironmentHost) -> KeptSection {
    listed_with(environment, host, "", false, &[]).expect("a section")
}

/// A line in a few words: how deep, what it is called, what stands beside it.
fn row(line: &KeptLine) -> String {
    let mut said = format!("{}{}", "  ".repeat(line.depth - 1), line.title);
    for part in [&line.detail, &line.status].into_iter().flatten() {
        said.push_str(" | ");
        said.push_str(part);
    }
    said
}

fn rows(section: &KeptSection) -> Vec<String> {
    section.lines.iter().map(row).collect()
}

fn menu(line: &KeptLine) -> Vec<&'static str> {
    line.menu.iter().map(|entry| entry.label).collect()
}

fn buttons(section: &KeptSection) -> Vec<&'static str> {
    section.actions.iter().map(|button| button.label).collect()
}

fn line<'a>(section: &'a KeptSection, title: &str) -> &'a KeptLine {
    section
        .lines
        .iter()
        .find(|line| line.title == title)
        .expect("a line of that name")
}

#[test]
fn lists_a_session_with_its_terminals_and_one_with_a_single_terminal_as_one_line() {
    let (host, environment) = (build(), rex(demo()));
    let section = listed(KeptEnvironment::Rex(&environment), &host);
    assert_eq!(section.key, "config:build-01/rex");
    assert_eq!(section.version.as_deref(), Some("1.0.2"));
    assert_eq!(section.status, "4 sessions");
    assert_eq!(buttons(&section), ["New session"]);
    assert!(section.notes.is_empty());
    assert!(section.watch);
    assert_eq!(
        rows(&section),
        [
            "release-2.15 | 3 terminals | waiting for you",
            "  cargo build --release | cargo · ~/src/edge | working 64%",
            "  zsh | ~/src/edge",
            "  deploy.sh staging | deploy.sh · ~/src/edge | waiting for you",
            "nightly-tests | pytest -x tests/integration · ~/src/edge | working 31%",
            "notes | runbook.md · ~/notes",
            "logs | journalctl -fu edge · /var/log",
        ]
    );
    let marks: Vec<RexStateMark> = section.lines.iter().map(|line| line.mark).collect();
    assert_eq!(
        marks,
        [
            // What needs the person most stands for the session.
            RexStateMark::Waiting,
            RexStateMark::Working {
                progress: Some(64.)
            },
            RexStateMark::Running,
            RexStateMark::Waiting,
            RexStateMark::Working {
                progress: Some(31.)
            },
            RexStateMark::Running,
            RexStateMark::Running,
        ]
    );
    // Only a line with lines beneath it opens and closes.
    let open: Vec<Option<bool>> = section.lines.iter().map(|line| line.open).collect();
    assert_eq!(open[..2], [Some(true), None]);
    assert_eq!(open[4], None);
    let keys: Vec<&str> = section.lines.iter().map(|line| line.key.as_str()).collect();
    assert_eq!(
        keys[..2],
        [
            "config:build-01/rex/session:release",
            "config:build-01/rex/session:release/block:b1"
        ]
    );
}

#[test]
fn offers_on_each_line_what_the_client_offers_there() {
    let (host, environment) = (build(), rex(demo()));
    let section = listed(KeptEnvironment::Rex(&environment), &host);
    let sessions = &environment.sessions;

    let release = line(&section, "release-2.15");
    assert_eq!(release.button.label, "Open with its layout");
    assert_eq!(release.button.icon, "ViewQuiltOutlined");
    assert_eq!(
        release.button.request,
        RexRequest::Open {
            host: host.clone(),
            session: sessions[0].clone(),
            terminal: None,
        }
    );
    assert_eq!(release.menu_label, "More actions for release-2.15");
    assert_eq!(menu(release), ["New terminal", "Rename…", "End session…"]);
    let flags: Vec<(bool, bool)> = release
        .menu
        .iter()
        .map(|entry| (entry.divider, entry.destructive))
        .collect();
    assert_eq!(flags, [(false, false), (true, false), (false, true)]);
    assert_eq!(
        release.hint,
        [
            ("Session", "release-2.15".to_owned()),
            ("Terminals", "3".to_owned()),
            ("Reports", "Roll out 2.15.0 to staging?".to_owned()),
        ]
    );

    // A session of one terminal is that terminal: it splits like one.
    let notes = line(&section, "notes");
    assert_eq!(notes.button.label, "Attach in a tab");
    assert_eq!(notes.button.icon, "TerminalOutlined");
    assert_eq!(
        menu(notes),
        [
            "New terminal",
            "New terminal to the right",
            "New terminal below",
            "Rename…",
            "End session…"
        ]
    );
    assert_eq!(
        notes.menu[2].request,
        RexRequest::Split {
            host: host.clone(),
            session: sessions[2].clone(),
            terminal: sessions[2].windows[0].terminals[0].clone(),
            direction: PaneDirection::Down,
        }
    );
    assert_eq!(
        notes.hint,
        [
            ("Session", "notes".to_owned()),
            ("Terminals", "1".to_owned()),
            ("Program", "nvim".to_owned()),
            ("Directory", "~/notes".to_owned()),
            ("Title", "runbook.md".to_owned()),
        ]
    );

    let deploy = line(&section, "deploy.sh staging");
    assert_eq!(deploy.button.label, "Attach in a tab");
    assert_eq!(
        deploy.button.request,
        RexRequest::Open {
            host: host.clone(),
            session: sessions[0].clone(),
            terminal: Some(sessions[0].windows[0].terminals[2].clone()),
        }
    );
    assert_eq!(deploy.menu_label, "More actions for deploy.sh staging");
    assert_eq!(
        menu(deploy),
        [
            "New terminal to the right",
            "New terminal below",
            "Rename…",
            "Close terminal…"
        ]
    );
    assert_eq!(
        deploy.hint,
        [
            ("Program", "deploy.sh".to_owned()),
            ("Directory", "~/src/edge".to_owned()),
            ("Title", "deploy.sh staging".to_owned()),
            ("Reports", "Roll out 2.15.0 to staging?".to_owned()),
            ("By", "deploy.sh".to_owned()),
        ]
    );

    // A program that says what it waits for has it said, on its line and its session's.
    let mut asking = demo();
    asking[0].windows[0].terminals[2].status = Some(
        serde_json::from_value(json!({
            "state": "blocked", "kind": "permission", "title": "Write to /etc/hosts",
        }))
        .unwrap(),
    );
    let environment = rex(asking);
    let section = listed(KeptEnvironment::Rex(&environment), &host);
    let waits = ("Waits for", "your permission".to_owned());
    let reports = ("Reports", "Write to /etc/hosts".to_owned());
    for title in ["release-2.15", "deploy.sh staging"] {
        let hint = &line(&section, title).hint;
        assert!(hint.contains(&waits), "{title}");
        assert!(hint.contains(&reports), "{title}");
    }
}

#[test]
fn puts_the_windows_of_a_session_between_it_and_its_terminals_when_it_has_several() {
    let (host, environment) = (build(), rex(vec![work(), single()]));
    let section = listed(KeptEnvironment::Rex(&environment), &host);
    assert_eq!(section.status, "2 sessions");
    assert_eq!(
        rows(&section),
        [
            "work | 2 windows · 4 terminals",
            "  Window 1 | 3 terminals",
            "    notes.md | vim",
            "    bash",
            "    logs",
            "  Window 2 | 1 terminal",
            "    shell",
            "deploys | bash",
        ]
    );
    // A window nobody named goes by its place.
    let main = line(&section, "Window 1");
    assert_eq!(main.open, Some(true));
    assert_eq!(main.key, "config:build-01/rex/session:work/window:1");
    assert_eq!(main.button.label, "Open with its layout");
    assert_eq!(
        main.button.request,
        RexRequest::OpenWindow {
            host: host.clone(),
            session: environment.sessions[0].clone(),
            window: "window:1".into(),
        }
    );
    assert_eq!(main.menu_label, "More actions for Window 1");
    assert_eq!(menu(main), ["Rename…", "Close window…"]);
    assert_eq!(
        line(&section, "notes.md").key,
        "config:build-01/rex/session:work/window:1/block:a"
    );

    // Folded, a window keeps its terminals to itself and a session its windows.
    let folded = listed_with(
        KeptEnvironment::Rex(&environment),
        &host,
        "",
        false,
        &["config:build-01/rex/session:work/window:1"],
    )
    .expect("a section");
    assert_eq!(
        rows(&folded)[..4],
        [
            "work | 2 windows · 4 terminals",
            "  Window 1 | 3 terminals",
            "  Window 2 | 1 terminal",
            "    shell"
        ]
    );
    assert_eq!(line(&folded, "Window 1").open, Some(false));
    let folded = listed_with(
        KeptEnvironment::Rex(&environment),
        &host,
        "",
        false,
        &["config:build-01/rex/session:work"],
    )
    .expect("a section");
    assert_eq!(
        rows(&folded),
        ["work | 2 windows · 4 terminals", "deploys | bash"]
    );
    // The heading folded shows the count and nothing beneath, and reads nothing again.
    let folded = listed_with(
        KeptEnvironment::Rex(&environment),
        &host,
        "",
        false,
        &["config:build-01/rex"],
    )
    .expect("a section");
    assert!(!folded.open);
    assert!(folded.lines.is_empty());
    assert!(!folded.watch);
    assert_eq!(folded.status, "2 sessions");
}

#[test]
fn says_that_no_server_runs_and_offers_to_start_it() {
    let stopped = RexEnvironment {
        version: Some("1.0.2".into()),
        running: false,
        sessions: Vec::new(),
    };
    let far = listed(KeptEnvironment::Rex(&stopped), &build());
    assert_eq!(far.status, "not running");
    assert_eq!(buttons(&far), ["Start the Rex server"]);
    assert_eq!(far.actions[0].icon, "PlayArrowOutlined");
    assert_eq!(
        far.actions[0].request,
        RexRequest::StartServer { host: build() }
    );
    assert_eq!(
        far.notes,
        [
            "Rex is installed, but no server is running for this user. Start it to keep terminals running here."
        ]
    );
    assert!(far.lines.is_empty());
    // Nothing answers: it is not asked every few seconds.
    assert!(!far.watch);
    // On this computer there is one user to speak of.
    let here = listed(KeptEnvironment::Rex(&stopped), &local());
    assert_eq!(
        here.notes,
        ["Rex is installed, but no server is running. Start it to keep terminals running here."]
    );
}

#[test]
fn says_what_a_session_is_while_there_is_none() {
    let environment = rex(Vec::new());
    let section = listed(KeptEnvironment::Rex(&environment), &build());
    assert_eq!(section.status, "0 sessions");
    assert_eq!(buttons(&section), ["New session"]);
    assert_eq!(
        section.actions[0].request,
        RexRequest::NewSession {
            host: build(),
            server: SessionServer::Rex,
        }
    );
    assert_eq!(
        section.notes,
        [
            "No sessions yet. A session is a shell that keeps running when you close its tab or lose the connection."
        ]
    );
    assert!(section.watch);
    // A session nothing runs in says so.
    let hollow = rex(vec![session(json!({
        "id": "session:hollow",
        "label": "hollow",
        "windows": [],
    }))]);
    let section = listed(KeptEnvironment::Rex(&hollow), &build());
    assert_eq!(rows(&section), ["hollow | empty"]);
    assert_eq!(section.lines[0].button.label, "Attach in a tab");
    assert_eq!(
        section.lines[0].hint,
        [
            ("Session", "hollow".to_owned()),
            ("Terminals", "0".to_owned())
        ]
    );
}

#[test]
fn lists_tmux_the_same_way_and_says_where_it_cannot_be_attached_to() {
    let environment = tmux(vec![work(), single()]);
    let section = listed(KeptEnvironment::Tmux(&environment), &build());
    assert_eq!(section.key, "config:build-01/tmux");
    assert_eq!(section.server, SessionServer::Tmux);
    assert_eq!(section.version.as_deref(), Some("3.4"));
    assert_eq!(section.status, "2 sessions");
    assert_eq!(buttons(&section), ["New session"]);
    assert_eq!(
        section.actions[0].request,
        RexRequest::NewSession {
            host: build(),
            server: SessionServer::Tmux,
        }
    );
    assert_eq!(rows(&section).len(), 8);
    // tmux names windows, not the panes that share one.
    assert_eq!(
        menu(line(&section, "notes.md")),
        [
            "New terminal to the right",
            "New terminal below",
            "Close terminal…"
        ]
    );
    assert_eq!(
        menu(line(&section, "shell")),
        [
            "New terminal to the right",
            "New terminal below",
            "Rename…",
            "Close terminal…"
        ]
    );

    // A tmux too old to attach to is listed with the reason and nothing to start.
    let old = TmuxEnvironment {
        unsupported: Some("tmux 2.9 is too old: Muxus needs 3.2 or newer.".into()),
        ..tmux(vec![single()])
    };
    let section = listed(KeptEnvironment::Tmux(&old), &build());
    assert!(section.actions.is_empty());
    assert_eq!(
        section.notes,
        ["tmux 2.9 is too old: Muxus needs 3.2 or newer."]
    );
    assert_eq!(rows(&section), ["deploys | bash"]);

    // A host that logs in with the computer's ssh program has no connection a tab could take.
    let system = EnvironmentHost {
        system_open_ssh: Some(true),
        ..build()
    };
    let section = listed(KeptEnvironment::Tmux(&environment), &system);
    assert!(section.actions.is_empty());
    assert_eq!(
        section.notes,
        [
            "Listed, but not attached to from here: a tmux tab takes Muxus's own SSH connection, which this host is set up not to use (system OpenSSH)."
        ]
    );
    // Rex goes through the program itself, so the same host starts Rex sessions.
    let rex = rex(vec![single()]);
    assert_eq!(
        buttons(&listed(KeptEnvironment::Rex(&rex), &system)),
        ["New session"]
    );

    // tmux has no server to start, and one that keeps nothing is not read again and again.
    let nothing = tmux(Vec::new());
    let section = listed(KeptEnvironment::Tmux(&nothing), &build());
    assert_eq!(section.status, "0 sessions");
    assert_eq!(buttons(&section), ["New session"]);
    assert!(!section.watch);
}

#[test]
fn offers_to_list_a_host_in_the_sidebar_again() {
    let environment = rex(vec![single()]);
    let section = listed_with(KeptEnvironment::Rex(&environment), &build(), "", true, &[])
        .expect("a section");
    assert_eq!(
        buttons(&section),
        ["Show its sessions in the sidebar", "New session"]
    );
    assert_eq!(section.actions[0].icon, "PushPinOutlined");
    assert_eq!(
        section.actions[0].request,
        RexRequest::ShowInSidebar {
            host: "config:build-01".into()
        }
    );
}

#[test]
fn a_search_keeps_the_sessions_and_terminals_it_finds() {
    let (host, environment) = (build(), rex(vec![work(), single()]));
    let found = |filter: &str| {
        listed_with(
            KeptEnvironment::Rex(&environment),
            &host,
            filter,
            false,
            &[],
        )
        .map(|section| rows(&section))
    };
    // A session found by its name shows all it holds.
    assert_eq!(found("work").map(|rows| rows.len()), Some(7));
    // One found by a terminal shows that terminal, by its program, title or directory.
    assert_eq!(
        found("vim"),
        Some(vec![
            "work | 2 windows · 4 terminals".to_owned(),
            "  Window 1 | 3 terminals".to_owned(),
            "    notes.md | vim".to_owned(),
        ])
    );
    assert_eq!(found("notes.md").map(|rows| rows.len()), Some(3));
    assert_eq!(found("bash").map(|rows| rows.len()), Some(4));
    // The section goes when nothing in it is found; the count stays that of the server.
    assert_eq!(found("postgres"), None);
    let section = listed_with(
        KeptEnvironment::Rex(&environment),
        &host,
        "deploys",
        false,
        &[],
    )
    .expect("a section");
    assert_eq!(section.status, "2 sessions");
    assert_eq!(rows(&section), ["deploys | bash"]);
    // A window somebody named is found by its name, with its terminals.
    let mut named = work();
    named.windows[1].named = Some(true);
    let environment = rex(vec![named]);
    let section = listed_with(
        KeptEnvironment::Rex(&environment),
        &host,
        "side",
        false,
        &[],
    )
    .expect("a section");
    assert_eq!(
        rows(&section),
        [
            "work | 2 windows · 4 terminals",
            "  side | 1 terminal",
            "    shell"
        ]
    );
}

#[test]
fn marks_terminals_by_what_needs_the_person_most() {
    let of = |status: serde_json::Value| terminal("a", json!({ "status": status }));
    let quiet = terminal("q", json!({}));
    let working = of(json!({ "state": "working", "progress": 40 }));
    let turning = of(json!({ "state": "working" }));
    let blocked = of(json!({ "state": "blocked" }));
    let failed = of(json!({ "state": "error" }));
    assert_eq!(
        rex_state_mark([&working], false, false),
        RexStateMark::Working {
            progress: Some(40.)
        }
    );
    assert_eq!(
        rex_state_mark([&turning], false, false),
        RexStateMark::Working { progress: None }
    );
    assert_eq!(
        rex_state_mark([&quiet, &blocked, &working], false, false),
        RexStateMark::Waiting
    );
    assert_eq!(
        rex_state_mark([&failed, &quiet], false, false),
        RexStateMark::Failed
    );
    assert_eq!(
        rex_state_mark([&quiet], false, false),
        RexStateMark::Running
    );
    assert_eq!(
        rex_state_mark([] as [&_; 0], false, false),
        RexStateMark::Running
    );
    // Without a tab showing them, quiet terminals are an outline; trouble stays filled.
    assert_eq!(
        rex_state_mark([&quiet], false, true),
        RexStateMark::Detached
    );
    assert_eq!(
        rex_state_mark([&blocked], false, true),
        RexStateMark::Waiting
    );
    assert_eq!(rex_state_mark([&failed], false, true), RexStateMark::Failed);
    // Read some time ago, nobody knows what they report now.
    for terminal in [&quiet, &working, &blocked, &failed] {
        assert_eq!(rex_state_mark([terminal], true, false), RexStateMark::Stale);
    }
}

// what the hub does about a line

fn work_pair() -> RexSession {
    session(json!({
        "id": "session:work",
        "label": "work",
        "windows": [{
            "id": "window:1",
            "label": "Window 1",
            "terminals": [
                { "id": "block:a", "label": "shell" },
                { "id": "block:b", "label": "logs" },
            ],
            "layout": { "terminal": "block:a" },
        }],
    }))
}

#[gpui::test]
fn opens_what_a_line_asks_to_open(cx: &mut TestAppContext) {
    let (host, session) = (local(), work_pair());
    let lab = Lab::new(cx);
    let asked = lab.hub(cx, |hub, cx| {
        hub.request(
            RexRequest::Open {
                host: host.clone(),
                session: session.clone(),
                terminal: Some(session.windows[0].terminals[1].clone()),
            },
            cx,
        )
    });
    assert!(asked.is_none());
    assert_eq!(lab.titles(), ["work · logs"]);

    let lab = Lab::new(cx);
    let asked = lab.hub(cx, |hub, cx| {
        hub.request(
            RexRequest::OpenWindow {
                host: host.clone(),
                session: session.clone(),
                window: "window:1".into(),
            },
            cx,
        )
    });
    assert!(asked.is_none());
    assert_eq!(lab.titles(), ["work · shell", "work · logs"]);

    let lab = Lab::new(cx);
    let asked = lab.hub(cx, |hub, cx| {
        hub.request(
            RexRequest::Open {
                host: host.clone(),
                session: session.clone(),
                terminal: None,
            },
            cx,
        )
    });
    assert!(asked.is_none());
    assert_eq!(lab.titles(), ["work · shell", "work · logs"]);
}

#[gpui::test]
fn asks_for_a_name_first_and_does_what_the_answer_says(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let host = local();
    let asked = lab
        .hub(cx, |hub, cx| {
            hub.request(
                RexRequest::NewSession {
                    host: host.clone(),
                    server: SessionServer::Rex,
                },
                cx,
            )
        })
        .expect("a question");
    let RexQuestion::Name(question) = &asked.question else {
        panic!("a name is asked for");
    };
    assert_eq!(question.title, "New Rex session");
    assert!(lab.actions().is_empty());
    lab.api.answer_next(ok());
    let stop = lab.hub(cx, |hub, cx| {
        hub.rex_answered(*asked, RexAnswer::Name("ops".into()), cx)
    });
    assert!(!stop);
    let sent: Vec<KeptAction> = lab
        .actions()
        .into_iter()
        .map(|(_, action)| action)
        .collect();
    assert_eq!(
        sent,
        [KeptAction::Rex(RexAction::NewSession {
            name: Some("ops".into())
        })]
    );

    // Dismissed, nothing is sent.
    let asked = lab
        .hub(cx, |hub, cx| {
            hub.request(
                RexRequest::RenameSession {
                    host: host.clone(),
                    session: work_pair(),
                },
                cx,
            )
        })
        .expect("a question");
    let stop = lab.hub(cx, |hub, cx| {
        hub.rex_answered(*asked, RexAnswer::Dismissed, cx)
    });
    assert!(!stop);
    assert_eq!(lab.actions().len(), 1);
}

#[gpui::test]
fn asks_before_ending_only_while_the_setting_says_so(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let (host, session) = (local(), work_pair());
    let end = RexRequest::EndSession {
        host: host.clone(),
        session: session.clone(),
    };
    lab.prefs(cx, |prefs| prefs.confirm_rex_end = true);
    let asked = lab
        .hub(cx, |hub, cx| hub.request(end.clone(), cx))
        .expect("a question");
    let RexQuestion::End(question) = &asked.question else {
        panic!("ending is confirmed");
    };
    assert_eq!(question.title, "End work?");
    assert!(lab.actions().is_empty());
    // The box ticked: the answer says to stop asking, and the session ends.
    lab.api.answer_next(ok());
    let stop = lab.hub(cx, |hub, cx| {
        hub.rex_answered(
            *asked,
            RexAnswer::Confirmed {
                dont_ask_again: true,
            },
            cx,
        )
    });
    assert!(stop);
    let ends = KeptAction::end_session(SessionServer::Rex, "session:work");
    assert_eq!(lab.actions().last().map(|sent| &sent.1), Some(&ends));

    // With the setting off the line ends the session at once.
    lab.prefs(cx, |prefs| prefs.confirm_rex_end = false);
    lab.api.answer_next(ok());
    let asked = lab.hub(cx, |hub, cx| hub.request(end.clone(), cx));
    assert!(asked.is_none());
    assert_eq!(lab.actions().len(), 2);
}

#[gpui::test]
fn reads_again_only_for_a_window_somebody_looks_at(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let host = local();
    lab.listed(cx, &host, vec![work_pair()]);
    let before = lab.reads();
    lab.hub(cx, |hub, cx| {
        hub.set_visible(false, cx);
        hub.request(RexRequest::Refresh { host: host.clone() }, cx)
    });
    assert_eq!(lab.reads(), before);
    lab.hub(cx, |hub, cx| {
        hub.set_visible(true, cx);
    });
    let seen = lab.reads();
    lab.hub(cx, |hub, cx| {
        hub.request(RexRequest::Refresh { host: host.clone() }, cx)
    });
    assert_eq!(lab.reads(), seen + 1);
}

#[gpui::test]
fn lists_a_host_in_the_sidebar_again(cx: &mut TestAppContext) {
    let lab = Lab::new(cx);
    let host = local();
    lab.listed(cx, &host, vec![work_pair()]);
    lab.hub(cx, |hub, cx| hub.set_hidden(&host.key, true, cx));
    assert_eq!(
        lab.record(cx, &host).and_then(|record| record.hidden),
        Some(true)
    );
    let asked = lab.hub(cx, |hub, cx| {
        hub.request(
            RexRequest::ShowInSidebar {
                host: host.key.clone(),
            },
            cx,
        )
    });
    assert!(asked.is_none());
    assert_ne!(
        lab.record(cx, &host).and_then(|record| record.hidden),
        Some(true)
    );
}
