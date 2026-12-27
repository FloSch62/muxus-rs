//! Port forwarding on the documentation's demo sandbox: the saved tunnels of
//! `hack/demo-env.mjs` (Grafana, Postgres via bastion, the lab SOCKS proxy) and a live
//! web-01 connection whose ssh_config LocalForward is running. web-01 is an in-process SSH
//! server reached through a `ProxyCommand`, so the panel shows its real host name. Nothing
//! touches the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes forwarding
//! ```
//!
//! `MUXUS_SCENE`:
//! - `panel` (default): the panel in the sidebar's sheet, where `tunnels.png` has it;
//! - `menu`: the options of the Grafana tunnel; `forward-menu`: what a right-click on
//!   the address of the running forward offers;
//! - `states`: tunnels that run, reconnect and failed, and the forwards of a session;
//! - `tool`: the panel as a tool of the web-01 tab, that connection alone; `tool-two`:
//!   the same after a forward was started there by hand, through "Forward on web-01";
//! - `adhoc`: "Forward on web-01";
//! - `editor` (a new tunnel), `editor-saved` (Postgres via bastion), `editor-custom` (a
//!   connection of the tunnel's own) and `editor-custom-open` (the same, both folds open);
//! - `form`, `form-remote`, `form-socks`: the rule form alone in its three modes, where
//!   `host-editor-forwards.png` has it.
//!
//! `MUXUS_THEME=dark` for the dark variant.

use std::path::Path;
use std::time::Duration;

use muxus_app::features::forwarding::panel::{ForwardingPanel, ForwardingPanelEvent, TITLE};
use muxus_app::features::forwarding::rule::{ForwardDraft, forward_draft};
use muxus_app::features::forwarding::rule_form::ForwardRuleForm;
use muxus_app::features::forwarding::tunnel_draft::ConnectionMode;
use muxus_app::features::host_editor::demo::{DemoSandbox, seed};
use muxus_core::api::{
    ConnectionInfo, ForwardInfo, ForwardLifecycle, ForwardOrigin, ForwardStatus, ForwardType,
    TunnelRecord,
};
use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, BackendOptions, RuntimeChoice, SessionEvent, SessionHandle};
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use muxus_ui::gpui_kit::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div, point, px, size,
};
use muxus_ui::theme::{ActiveTheme, Mode};

struct Demo {
    backend: Backend,
    _server: TestServer,
    _session: SessionHandle,
    _runtime: tokio::runtime::Runtime,
}

/// Point web-01 at the in-process server, keeping its demo host name.
fn route_web_01(home: &Path, port: u16) {
    let path = home.join(".ssh/config");
    let config = std::fs::read_to_string(&path).unwrap();
    let config = config.replacen(
        "    HostName web-01.prod.internal\n",
        &format!("    HostName web-01.prod.internal\n    ProxyCommand nc 127.0.0.1 {port}\n"),
        1,
    );
    std::fs::write(path, config).unwrap();
}

fn start_demo(scratch: &Path) -> Demo {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let server = runtime.block_on(start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    ));
    let sandbox = DemoSandbox::create(scratch).unwrap();
    route_web_01(&sandbox.home, server.port());
    let mut options = BackendOptions::sandbox(&sandbox.data, &sandbox.home);
    options.autostart_tunnels = false;
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime.block_on(Backend::start(options)).unwrap();
    runtime.block_on(seed(&backend)).unwrap();
    let connect: TerminalClientMessage = serde_json::from_value(serde_json::json!({
        "op": "connect",
        "profile": { "kind": "ssh", "target": "web-01" },
        "cols": 80,
        "rows": 24
    }))
    .unwrap();
    let session = backend.open_session(connect);
    runtime.block_on(async {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(20), session.next_event())
                .await
                .expect("the session answers")
                .expect("the session stays open");
            if let SessionEvent::Message(message) = event {
                match message {
                    TerminalServerMessage::HostKey(_) => {
                        session.send(TerminalClientMessage::HostKeyResponse { accept: true })
                    }
                    TerminalServerMessage::AuthPrompt(_) => {
                        session.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                            answers: vec!["pw".into()],
                            remember_password: None,
                            skipped: None,
                        }))
                    }
                    TerminalServerMessage::Ready { .. } => break,
                    TerminalServerMessage::Exit { message, .. } => {
                        panic!("the demo session ended: {message:?}")
                    }
                    _ => {}
                }
            }
        }
    });
    // Let the config forward come up.
    std::thread::sleep(Duration::from_millis(500));
    Demo {
        backend,
        _server: server,
        _session: session,
        _runtime: runtime,
    }
}

/// Where the sidebar's sheet lies in the window of the reference pictures: beside the
/// 48px rail and under the top bar, with the status bar below it.
const SHEET_LEFT: f32 = 47.;
const SHEET_TOP: f32 = 58.;
const SHEET_WIDTH: f32 = 280.;
const SHEET_BOTTOM: f32 = 32.;
const SHEET_RADIUS: f32 = 10.;
/// A tool pane of a tab, where the second tab view of the 1420px window has it.
const TOOL_LEFT: f32 = 877.5;
const TOOL_TOP: f32 = 97.;
const TOOL_WIDTH: f32 = 535.5;
const TOOL_HEIGHT: f32 = 750.;
/// Where the Forwarding section of the host editor has the rule form.
const FORM_LEFT: f32 = 492.;
const FORM_TOP: f32 = 395.;
const FORM_WIDTH: f32 = 639.;

enum Shown {
    /// The panel in the sidebar.
    Sidebar(Entity<ForwardingPanel>),
    /// The panel as a tool of a tab.
    Tool(Entity<ForwardingPanel>),
    /// The rule form on a dialog's paper.
    Form(Entity<ForwardRuleForm>),
}

/// The window around what is shown: the frame's colour and the sheet or pane on it.
struct Scene {
    shown: Shown,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let window = div().relative().size_full();
        match &self.shown {
            Shown::Sidebar(panel) => window.bg(p.sidebar).child({
                // The sidebar draws the title row of its panels.
                let actions = panel.update(cx, |panel, cx| panel.header_actions(cx));
                let header = actions.into_iter().fold(
                    muxus_ui::widgets::PanelHeader::new("SwapHorizOutlined", TITLE),
                    |header, action| header.action(action),
                );
                div()
                    .absolute()
                    .left(px(SHEET_LEFT))
                    .top(px(SHEET_TOP))
                    .bottom(px(SHEET_BOTTOM))
                    .w(px(SHEET_WIDTH))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded_tl(px(SHEET_RADIUS))
                    .rounded_bl(px(SHEET_RADIUS))
                    .border_1()
                    .border_color(p.sidebar_edge)
                    .bg(p.sidebar_sheet)
                    .child(header)
                    .child(panel.clone())
            }),
            Shown::Tool(panel) => window.bg(p.sidebar).child(
                div()
                    .absolute()
                    .left(px(TOOL_LEFT))
                    .top(px(TOOL_TOP))
                    .w(px(TOOL_WIDTH))
                    .h(px(TOOL_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(panel.clone()),
            ),
            Shown::Form(form) => window.bg(p.background_paper).child(
                div()
                    .absolute()
                    .left(px(FORM_LEFT))
                    .top(px(FORM_TOP))
                    .w(px(FORM_WIDTH))
                    .child(form.clone()),
            ),
        }
    }
}

/// The lists of the `states` scene: every state a tunnel's row and a forward's row have.
fn states() -> (Vec<TunnelRecord>, Vec<ForwardInfo>, Vec<ConnectionInfo>) {
    let tunnel = |id: &str, name: &str, target: &str, kind, bind_port, to: Option<(&str, u16)>| {
        TunnelRecord {
            id: id.into(),
            name: Some(name.into()),
            target: target.into(),
            ssh_options: None,
            kind,
            bind_port,
            target_host: to.map(|(host, _)| host.into()),
            target_port: to.map(|(_, port)| port),
            auto_start: id == "grafana",
            auto_reconnect: id != "postgres",
            created_at: String::new(),
            updated_at: String::new(),
        }
    };
    let tunnels = vec![
        tunnel(
            "grafana",
            "Grafana",
            "web-01",
            ForwardType::Local,
            3000,
            Some(("127.0.0.1", 3000)),
        ),
        tunnel(
            "socks",
            "Lab SOCKS proxy",
            "bastion",
            ForwardType::Dynamic,
            1080,
            None,
        ),
        tunnel(
            "postgres",
            "Postgres (via bastion)",
            "bastion",
            ForwardType::Local,
            15432,
            Some(("db-01.prod.internal", 5432)),
        ),
        tunnel(
            "metrics",
            "Metrics",
            "cache-01",
            ForwardType::Local,
            9090,
            Some(("127.0.0.1", 9090)),
        ),
    ];
    let forward =
        |id: &str, tunnel: Option<&TunnelRecord>, kind, bind_port, to: Option<(&str, u16)>| {
            ForwardInfo {
                id: id.into(),
                conn_id: if tunnel.is_some() {
                    "c-tunnel"
                } else {
                    "c-web"
                }
                .into(),
                kind,
                bind_port,
                target_host: to.map(|(host, _)| host.into()),
                target_port: to.map(|(_, port)| port),
                origin: ForwardOrigin::Manual,
                lifecycle: if tunnel.is_some() {
                    ForwardLifecycle::Independent
                } else {
                    ForwardLifecycle::Session
                },
                status: ForwardStatus::Active,
                error: None,
                tunnel_id: tunnel.map(|tunnel| tunnel.id.clone()),
            }
        };
    let of = |index: usize, id: &str| {
        let tunnel: &TunnelRecord = &tunnels[index];
        let to = tunnel.target_host.as_deref().zip(tunnel.target_port);
        forward(id, Some(tunnel), tunnel.kind, tunnel.bind_port, to)
    };
    let forwards = vec![
        of(0, "f-grafana"),
        ForwardInfo {
            status: ForwardStatus::Reconnecting,
            error: Some("connect ECONNREFUSED 10.0.4.7:22".into()),
            ..of(1, "f-socks")
        },
        ForwardInfo {
            status: ForwardStatus::Error,
            error: Some("could not listen on 127.0.0.1:15432: address already in use".into()),
            ..of(2, "f-postgres")
        },
        ForwardInfo {
            status: ForwardStatus::Starting,
            ..of(3, "f-metrics")
        },
        ForwardInfo {
            origin: ForwardOrigin::Config,
            ..forward(
                "f-config",
                None,
                ForwardType::Local,
                8080,
                Some(("127.0.0.1", 8080)),
            )
        },
        forward(
            "f-admin",
            None,
            ForwardType::Local,
            8443,
            Some(("admin.prod.internal", 8443)),
        ),
        forward("f-proxy", None, ForwardType::Dynamic, 1081, None),
        ForwardInfo {
            status: ForwardStatus::Error,
            error: Some("remote bind failed".into()),
            ..forward(
                "f-back",
                None,
                ForwardType::Remote,
                9000,
                Some(("localhost", 3000)),
            )
        },
    ];
    let connections = vec![ConnectionInfo {
        id: "c-web".into(),
        target: "web-01".into(),
        user: "deploy".into(),
        host: "web-01.prod.internal".into(),
        port: 22,
        metadata_alias: Some("web-01".into()),
        profile_id: None,
        use_config: Some(true),
        sftp_available: true,
    }];
    (tunnels, forwards, connections)
}

/// The draft a rule form of the scenes opens on.
/// The forward the `tool-two` scene starts by hand.
fn by_hand() -> ForwardDraft {
    ForwardDraft {
        bind_port: "9000".into(),
        target_port: "9000".into(),
        ..forward_draft(None)
    }
}

fn form_draft(scene: &str) -> ForwardDraft {
    let kind = match scene {
        "form-remote" => ForwardType::Remote,
        "form-socks" => ForwardType::Dynamic,
        _ => ForwardType::Local,
    };
    ForwardDraft {
        kind,
        ..forward_draft(None)
    }
}

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let demo = start_demo(scratch.path());
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_else(|_| "panel".into());
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Mode::Dark,
        _ => Mode::Light,
    };
    let fullscreen = std::env::var("MUXUS_WINDOW").as_deref() == Ok("fullscreen");
    let backend = demo.backend.clone();
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx: &mut App| {
            muxus_ui::init(mode, cx);
            let bounds = Bounds::centered(None, size(px(1420.), px(880.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Muxus".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(16.), px(18.))),
                }),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some("muxus".into()),
                ..Default::default()
            };
            let backend = backend.clone();
            let scene = scene.clone();
            let opening = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                if scene.starts_with("form") {
                    let draft = form_draft(&scene);
                    let form = cx.new(|cx| ForwardRuleForm::new(draft, "db-primary", window, cx));
                    return cx.new(|_| Scene {
                        shown: Shown::Form(form),
                    });
                }
                let panel = cx.new(|cx| ForwardingPanel::new(backend.clone(), None, cx));
                window
                    .subscribe(&panel, cx, |_, event: &ForwardingPanelEvent, _, _| {
                        let ForwardingPanelEvent::Prompt { .. } = event;
                        eprintln!("the demo tunnels need no sign-in");
                    })
                    .detach();
                if scene != "panel" {
                    // Wait for the lists, then open the scene's popup.
                    let target = panel.clone();
                    let scene = scene.clone();
                    window
                        .spawn(cx, async move |cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(1500))
                                .await;
                            let _ = cx.update(|window, cx| {
                                target.update(cx, |panel, cx| {
                                    let tunnel = |panel: &ForwardingPanel, name: &str| {
                                        panel
                                            .tunnels()
                                            .iter()
                                            .find(|tunnel| tunnel.name.as_deref() == Some(name))
                                            .cloned()
                                    };
                                    let conn = panel.connections().first().cloned();
                                    match scene.as_str() {
                                        "menu" => {
                                            if let Some(tunnel) = tunnel(panel, "Grafana") {
                                                panel.show_menu(&tunnel.id, cx);
                                            }
                                        }
                                        "forward-menu" => {
                                            let id = panel.forwards().first().map(|f| f.id.clone());
                                            if let Some(id) = id {
                                                // Where a right-click on its address is.
                                                let at = point(px(138.), px(432.));
                                                panel.show_forward_menu(&id, Some(at), cx);
                                            }
                                        }
                                        "states" => {
                                            let (tunnels, forwards, connections) = states();
                                            panel.set_lists(tunnels, forwards, connections, cx);
                                        }
                                        "tool" => {
                                            panel.set_connection(conn.map(|conn| conn.id), cx);
                                        }
                                        "tool-two" => {
                                            if let Some(conn) = conn {
                                                panel.set_connection(Some(conn.id.clone()), cx);
                                                panel.show_session_forward(&conn.id, window, cx);
                                            }
                                            if let Some(dialog) = panel.session_forward() {
                                                dialog.update(cx, |dialog, cx| {
                                                    dialog.form().update(cx, |form, cx| {
                                                        form.set_draft(by_hand(), window, cx);
                                                    });
                                                    dialog.submit(window, cx);
                                                });
                                            }
                                        }
                                        "adhoc" => {
                                            if let Some(conn) = conn {
                                                panel.show_session_forward(&conn.id, window, cx);
                                            }
                                        }
                                        "editor-saved" => {
                                            let saved = tunnel(panel, "Postgres (via bastion)");
                                            panel.edit_tunnel(saved, window, cx);
                                        }
                                        _ => panel.edit_tunnel(None, window, cx),
                                    }
                                    if scene.starts_with("editor-custom")
                                        && let Some(editor) = panel.editor()
                                    {
                                        editor.update(cx, |editor, cx| {
                                            editor.set_connection(
                                                ConnectionMode::Custom,
                                                "",
                                                window,
                                                cx,
                                            );
                                            if scene == "editor-custom-open" {
                                                editor.unfold(cx);
                                            }
                                        });
                                    }
                                });
                            });
                        })
                        .detach();
                }
                let shown = if scene.starts_with("tool") {
                    Shown::Tool(panel)
                } else {
                    Shown::Sidebar(panel)
                };
                cx.new(|_| Scene { shown })
            });
            muxus_ui::widgets::window_frame::open_or_quit(opening, cx);
        });
    drop(demo);
}
