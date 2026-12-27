//! Rex and tmux sessions: their section of the Workloads panel on the demo host build-01,
//! and the questions asked about them. The sessions are those of `hack/capture-fakes.mjs`
//! (release-2.15 with three terminals, nightly-tests, notes, logs). No server is asked and
//! nothing touches the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=end out.png -- \
//!     target/debug/examples/scenes rex
//! ```
//!
//! `MUXUS_SCENE`, the section in the sidebar's sheet: `sessions` (default), `stopped` (Rex is
//! installed and no server runs), `empty` (a server with no sessions), `problem` (the
//! server did not answer), `tmux` (Rex and tmux side by side), `windows` (a session with two
//! windows), `hidden` (the host is not listed in the sidebar).
//!
//! The questions, over the app's background: `new`, `new-tmux`, `rename`,
//! `rename-window`, `rename-terminal`, `end` (a session of three terminals), `end-one` (of
//! one), `close-window`, `close-terminal`, `close` (what the close button of a kept tab
//! does), `link` (a program asks to open a page, with a port forwarded for it) and
//! `link-own-port` (a page of the host itself). `MUXUS_THEME=dark` for the dark variant.

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::support::scene;

use muxus_app::features::environments::hub::{EnvironmentsHub, PanelScope};
use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::environments::panel::{EnvironmentsPanel, PanelPlacement, workloads_view};
use muxus_app::features::rex::RexPrefs;
use muxus_app::features::rex::actions::{
    Asked, ask_close_rex_terminal, ask_close_rex_window, ask_end_rex_session, ask_new_rex_session,
    ask_rename_rex_session, ask_rename_rex_terminal, ask_rename_rex_window, close_kept_tab,
};
use muxus_app::features::rex::dialogs::{RexDialog, RexDialogQuestion};
use muxus_app::features::rex::open::{RexOpenContext, RexOpenDecision, RexOpenGate};
use muxus_app::features::rex::sessions::KeptReading;
use muxus_app::features::rex::tabs::rex_profile;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::model::SshProfile;
use muxus_app::model::palette::demo;
use muxus_app::state::tabs::{TabStatus, TerminalTab};
use muxus_core::environments::{HostEnvironment, KeptTerminal};
use muxus_core::rex::{RexEnvironment, RexReadingResponse, RexSession, SessionServer};
use muxus_core::tmux::TmuxEnvironment;
use muxus_store::prefs::state::{KeptTabCloseAction, RexOpenLinks, ThemeMode, WorkloadGrouping};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, Mode};
use serde_json::{Value, json};

/// The questions among the scenes.
const QUESTIONS: [&str; 12] = [
    "new",
    "new-tmux",
    "rename",
    "rename-window",
    "rename-terminal",
    "end",
    "end-one",
    "close-window",
    "close-terminal",
    "close",
    "link",
    "link-own-port",
];

fn build() -> EnvironmentHost {
    EnvironmentHost {
        key: "ssh:build-01".into(),
        label: "build-01".into(),
        profile: Some(SshProfile::new("build-01")),
        color: Some(demo::GREEN.into()),
        icon: Some("ubuntu".into()),
        ..EnvironmentHost::default()
    }
}

/// A session of one window with one terminal.
fn alone(id: &str, label: &str, mut terminal: Value) -> Value {
    terminal["id"] = json!(format!("block:{id}"));
    terminal["label"] = json!("shell");
    json!({
        "id": format!("session:{id}"),
        "label": label,
        "windows": [{
            "id": format!("window:{id}"),
            "label": "Window 1",
            "terminals": [terminal],
            "layout": { "terminal": format!("block:{id}") },
        }],
    })
}

/// `REX_SESSIONS`: what build-01 keeps running.
fn sessions() -> Vec<RexSession> {
    let listed = json!([
        {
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
        },
        alone("nightly", "nightly-tests", json!({
            "title": "pytest -x tests/integration", "process": "pytest", "cwd": "~/src/edge",
            "status": { "state": "working", "app": "pytest", "progress": 31 },
        })),
        alone("notes", "notes", json!({
            "title": "runbook.md", "process": "nvim", "cwd": "~/notes",
        })),
        alone("logs", "logs", json!({
            "title": "journalctl -fu edge", "process": "journalctl", "cwd": "/var/log",
        })),
    ]);
    serde_json::from_value(listed).expect("the demo sessions")
}

/// The first session with a second window somebody named, and a terminal that failed.
fn with_windows() -> Vec<RexSession> {
    let mut listed = sessions();
    let tests = json!({
        "id": "window:tests",
        "label": "Tests",
        "named": true,
        "terminals": [
            {
                "id": "block:t1", "label": "shell", "title": "vitest --watch",
                "process": "vitest", "cwd": "~/src/edge/web",
                "status": { "state": "error", "app": "vitest", "message": "3 tests failed" },
            },
            { "id": "block:t2", "label": "coverage", "named": true, "process": "zsh", "cwd": "~/src/edge/web" },
        ],
        "layout": {
            "direction": "vertical",
            "ratio": 0.5,
            "first": { "terminal": "block:t1" },
            "second": { "terminal": "block:t2" },
        },
    });
    listed[0]
        .windows
        .push(serde_json::from_value(tests).expect("a window"));
    listed.truncate(2);
    listed
}

/// What tmux keeps on the host beside Rex.
fn tmux_sessions() -> Vec<RexSession> {
    let listed = json!([
        {
            "id": "1796800000$0",
            "label": "deploy",
            "server": "tmux",
            "windows": [
                {
                    "id": "1796800000@0",
                    "label": "bash",
                    "terminals": [
                        { "id": "1796800000%0", "label": "bash", "process": "bash", "cwd": "~/deploy" },
                        { "id": "1796800000%1", "label": "tail", "process": "tail", "cwd": "/var/log/edge" },
                    ],
                },
            ],
        },
        {
            "id": "1796800000$1",
            "label": "irc",
            "server": "tmux",
            "windows": [{
                "id": "1796800000@2",
                "label": "weechat",
                "terminals": [
                    { "id": "1796800000%2", "label": "weechat", "process": "weechat", "cwd": "~" },
                ],
            }],
        },
    ]);
    serde_json::from_value(listed).expect("the tmux sessions")
}

fn rex(version: Option<&str>, running: bool, sessions: Vec<RexSession>) -> HostEnvironment {
    HostEnvironment::Rex(RexEnvironment {
        version: version.map(String::from),
        running,
        sessions,
    })
}

/// The question a scene is about.
fn question(which: &str) -> RexDialogQuestion {
    let (host, listed, prefs) = (build(), sessions(), RexPrefs::default());
    let release = &listed[0];
    let cargo = &release.windows[0].terminals[0];
    let link = |url: &str| {
        let context = RexOpenContext {
            tab_id: "tab-notes".into(),
            title: "notes · runbook.md · build-01".into(),
            remote: true,
            conn_id: Some("demo-build-01".into()),
        };
        match RexOpenGate::default().decide(url, &context, RexOpenLinks::Ask, Instant::now()) {
            RexOpenDecision::Ask(question) => RexDialogQuestion::from(question),
            other => panic!("the link is asked about, not {other:?}"),
        }
    };
    let asked = match which {
        "link" => {
            return link(
                "https://auth.example.net/device?user_code=WDJB-MJHT&redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback",
            );
        }
        "link-own-port" => return link("http://localhost:5173/"),
        "new-tmux" => ask_new_rex_session(&host, SessionServer::Tmux),
        "rename" => ask_rename_rex_session(&host, release),
        "rename-window" => ask_rename_rex_window(&host, release, &release.windows[0]),
        "rename-terminal" => ask_rename_rex_terminal(&host, release, cargo),
        "end" => ask_end_rex_session(&host, release, &prefs),
        "end-one" => ask_end_rex_session(&host, &listed[1], &prefs),
        "close-window" => ask_close_rex_window(&host, release, &release.windows[0], &prefs),
        "close-terminal" => ask_close_rex_terminal(&host, release, cargo, &prefs),
        "close" => {
            let attached = rex_profile(
                &host,
                KeptTerminal {
                    session: Some("session:notes".into()),
                    block: Some("block:notes".into()),
                    name: Some("notes".into()),
                    ..KeptTerminal::default()
                },
                SessionServer::Rex,
            );
            let mut tab = TerminalTab::fresh(
                "tab-notes",
                "pane-1",
                "notes · runbook.md · build-01",
                Some(attached),
            );
            tab.status = TabStatus::Connected;
            tab.conn_id = Some("demo-build-01".into());
            close_kept_tab(&tab, "runbook.md", KeptTabCloseAction::Ask, &prefs)
        }
        _ => ask_new_rex_session(&host, SessionServer::Rex),
    };
    match asked {
        Asked::Ask(ask) => ask.question.into(),
        _ => panic!("the scene {which} asks nothing"),
    }
}

/// Where the reference pictures have the sidebar's sheet, and the panel in it.
struct Sheet {
    panel: Entity<EnvironmentsPanel>,
}

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        // Tab walks the panel's stops, as in the window.
        muxus_ui::widgets::focus::tab_order(div())
            .absolute()
            .left(px(47.))
            .top(px(58.))
            .w(px(554.))
            .h(px(790.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(p.sidebar_edge)
            .bg(p.sidebar_sheet)
            .child(self.panel.clone())
    }
}

fn questions(which: String) {
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let which = which.clone();
            scene::open(cx, move |window, cx| {
                let asked = question(&which);
                cx.new(|cx| RexDialog::new(asked, window, cx)).into()
            });
        });
}

fn section(which: String) {
    let scratch = tempfile::tempdir().unwrap();
    let (backend, runtime) = scene::demo_backend(scratch.path());
    let prefs = runtime.block_on(async {
        let mut prefs = backend.prefs().await.expect("read the preferences");
        prefs.workload_grouping = WorkloadGrouping::Host;
        prefs.theme_mode = match scene::mode() {
            Mode::Dark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        };
        prefs
    });
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            SettingsPrefs::init(backend.clone(), prefs.clone(), cx);
            let backend = backend.clone();
            let which = which.clone();
            scene::open(cx, move |window, cx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or_default();
                let host = build();
                let nothing = || rex(Some("1.0.2"), true, Vec::new());
                let environments = match which.as_str() {
                    "stopped" => vec![rex(Some("1.0.2"), false, Vec::new())],
                    "empty" | "problem" => vec![nothing()],
                    "tmux" => vec![
                        rex(Some("1.0.2"), true, sessions()),
                        HostEnvironment::Tmux(TmuxEnvironment {
                            version: Some("3.4".into()),
                            sessions: tmux_sessions(),
                            unsupported: None,
                        }),
                    ],
                    "windows" => vec![rex(Some("1.0.2"), true, with_windows())],
                    _ => vec![rex(None, true, sessions())],
                };
                // A server that keeps nothing is filed under the host's idle tools.
                let idle = matches!(which.as_str(), "stopped" | "empty" | "problem");
                let hub = cx.new(|_| EnvironmentsHub::new(backend));
                hub.update(cx, |hub, cx| {
                    hub.show_reading(host.clone(), environments, now, cx);
                    if which == "problem" {
                        let HostEnvironment::Rex(environment) = nothing() else {
                            unreachable!("a Rex server");
                        };
                        let reading = KeptReading {
                            rex: RexReadingResponse {
                                environment: Some(environment),
                                problem: Some(
                                    "rex: the server did not answer within 5 seconds".into(),
                                ),
                            },
                            ..KeptReading::default()
                        };
                        hub.show_kept_reading(&host, &reading, cx);
                    }
                    hub.set_panel(PanelScope::Host(host.key.clone()), cx);
                });
                let panel = workloads_view(hub, PanelPlacement::Sidebar, window, cx);
                panel.update(cx, |panel, cx| {
                    if idle {
                        panel.set_open(&format!("host:{}/idle", host.key), true, cx);
                    }
                    if which == "hidden" {
                        panel.set_kept_hidden([host.key.clone()], cx);
                    }
                });
                cx.new(|_| Sheet { panel }).into()
            });
        });
    drop(runtime);
}

pub fn main() {
    let which = scene::scene("sessions");
    if QUESTIONS.contains(&which.as_str()) {
        questions(which);
    } else {
        section(which);
    }
}
