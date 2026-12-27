//! The file browser and remote editor against an in-process SSH/SFTP server
//! seeded like `hack/demo-env.mjs` (web-01's `/home/deploy`), placed where the
//! documentation screenshots show them.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=sftp out.png -- \
//!     target/debug/examples/scenes sftp
//! ```
//!
//! `MUXUS_SCENE`: `sftp` (beside the terminal, `sftp.png`), `remote-editor`
//! (`remote-editor.png`), `sidebar` (docked in the sidebar), `window` (the
//! file browser's own window; `MUXUS_SFTP_OPEN=a,b?` opens files beside it, one ending
//! in `?` only to look at). `MUXUS_THEME=dark` for the dark variants. Everything lives in
//! a scratch folder; nothing touches the real home directory.
//!
//! More of the file browser: `sides` (two sides filling the window, `sftp-sides.png`: web-02
//! beside web-01) and `local` (this computer's files, in the sidebar).
//! `MUXUS_SCENE=preview` shows a file as itself or the page that stands in for it, by
//! `MUXUS_PREVIEW=picture|font|pdf|binary`, or the file `MUXUS_PREVIEW_FILE` names;
//! `MUXUS_PDF` works the reader of a PDF and `MUXUS_AUDIO` the player of a sound file or the
//! controls of a video (see there).
//! `MUXUS_SFTP_VIEW=details|tree|icons|large-icons` picks the view (the tree opens `conf` and
//! `logs`), `MUXUS_SFTP_SELECT=a,b` selects entries, `MUXUS_SFTP_SECOND=local` shows this
//! computer's files on the second side, and `MUXUS_SFTP_SECOND=host:<alias>` a host of the
//! scene's SSH configuration the window connects to by itself: `host:db-01` is not there
//! (the reason and "Reconnect"), `host:web-01` asks for a password nobody gives (still
//! connecting). `MUXUS_SFTP_PICKER=1` opens "Show beside" with the saved hosts, and
//! `MUXUS_SFTP_RENAME=1` the prompt that renames the selected entry.
//!
//! `MUXUS_EDITOR_FILE=<local file>` copies that file into the remote home and
//! opens it in the `remote-editor` scene instead of `docker-compose.yml`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{Local, TimeZone};
use muxus_app::features::sftp::dialogs::DialogHost;
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::file_side::{FileSideHost, FileSideSession};
use muxus_app::features::sftp::panel::{SftpPanel, SftpPanelEvent, SftpPanelOptions};
use muxus_app::features::sftp::placement::SftpPlace;
use muxus_app::features::sftp::preview_page::{
    FilePreviewPage, FilePreviewRequest, PreviewHooks, Refused,
};
use muxus_app::features::sftp::selection::SftpSelectGesture;
use muxus_app::features::sftp::sound::controls::Part;
use muxus_app::features::sftp::sound::sink::{ClockSink, SinkProbe};
use muxus_app::features::sftp::sound_view::SoundOutput;
use muxus_app::features::sftp::view::FileBrowserView;
use muxus_app::features::sftp::window::{SftpWindow, SftpWindowLaunch};
use muxus_app::features::sftp::{self, services};
use muxus_core::protocol::{AuthPromptResponse, TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, BackendOptions, RuntimeChoice, SessionEvent, SessionHandle};
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use muxus_ssh::testing::sftp_server::{SftpServerOptions, register};
use muxus_ui::gpui_kit::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div, point, px, size,
};
use muxus_ui::theme::{ActiveTheme, Mode};

const DOCKER_COMPOSE: &str = r#"services:
  edge:
    image: ghcr.io/acme/edge:2.8.1
    restart: unless-stopped
    ports:
      - "80:8080"
    environment:
      LOG_LEVEL: info
      UPSTREAM: http://cache-01:6379
    healthcheck:
      test: ["CMD", "curl", "-fsS", "http://localhost:8080/healthz"]
      interval: 10s
"#;

const DEPLOY_SH: &str = r#"#!/usr/bin/env bash
set -euo pipefail

RELEASE="${1:-latest}"
echo "==> pulling edge:${RELEASE}"
docker compose pull edge
echo "==> restarting"
docker compose up -d --no-deps edge
docker compose ps
"#;

const README: &str = "# web-01

Front-end node behind the load balancer.

- `deploy.sh <tag>` rolls a new edge release
- `docker compose logs -f edge` tails the access log
- metrics: http://web-01:9100/metrics
";

/// web-01's home as the demo shows it, every entry dated 2026-07-25 20:17.
fn seed_remote(root: &Path) -> PathBuf {
    let home = root.join("home/deploy");
    for dir in ["backups", "bin", "conf", "logs"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    std::fs::write(home.join("docker-compose.yml"), DOCKER_COMPOSE).unwrap();
    std::fs::write(home.join("deploy.sh"), DEPLOY_SH).unwrap();
    std::fs::write(home.join("README.md"), README).unwrap();
    std::fs::write(
        home.join("conf/edge.env"),
        "LOG_LEVEL=info\nUPSTREAM=http://cache-01:6379\nTIMEOUT=5s\n",
    )
    .unwrap();
    std::fs::write(home.join("logs/error.log"), "no errors in the last 24h\n").unwrap();
    if let Ok(file) = std::env::var("MUXUS_EDITOR_FILE") {
        let file = Path::new(&file);
        std::fs::copy(file, home.join(file.file_name().unwrap())).unwrap();
    }
    if std::env::var("MUXUS_SCENE").as_deref() == Ok("preview") {
        // What the page shows as itself, and what it leaves to other programs.
        image::RgbaImage::from_fn(480, 300, |x, y| {
            let inside = (x as i32 - 240).pow(2) + (y as i32 - 150).pow(2) < 140 * 140;
            let shade = |base: u8| base.saturating_add(((x + y) / 6) as u8);
            image::Rgba([
                shade(40),
                shade(110),
                shade(190),
                if inside { 255 } else { 0 },
            ])
        })
        .save(home.join("harbour.png"))
        .unwrap();
        let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        std::fs::copy(
            fonts.join("JetBrainsMono-700-Italic.ttf"),
            home.join("JetBrainsMono-BoldItalic.ttf"),
        )
        .unwrap();
        std::fs::write(home.join("backup.tar.gz"), [0x1f, 0x8b, 8, 0, 0, 0, 0, 0]).unwrap();
        std::fs::write(home.join("manual.pdf"), manual_pdf()).unwrap();
        // Any other file to show as itself (`MUXUS_PREVIEW_FILE`).
        if let Ok(file) = std::env::var("MUXUS_PREVIEW_FILE") {
            let file = Path::new(&file);
            std::fs::copy(file, home.join(file.file_name().unwrap())).unwrap();
        }
    }
    let when = Local
        .with_ymd_and_hms(2026, 7, 25, 20, 17, 0)
        .single()
        .unwrap();
    let time = std::time::UNIX_EPOCH + Duration::from_secs(when.timestamp() as u64);
    for name in [
        "backups",
        "bin",
        "conf",
        "logs",
        "docker-compose.yml",
        "deploy.sh",
        "README.md",
    ] {
        std::fs::File::open(home.join(name))
            .unwrap()
            .set_modified(time)
            .unwrap();
    }
    home
}

/// web-02's home, for the second side: a few folders and two small files.
fn seed_second(root: &Path) {
    let home = root.join("home/deploy");
    for dir in ["bin", "logs", "src"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    std::fs::write(home.join("notes.txt"), "check the disk soon\n").unwrap();
    std::fs::write(
        home.join("README.md"),
        "# web-02\n\nSecond front-end node behind the load balancer.\nMirror.",
    )
    .unwrap();
}

/// This computer's home in the scratch folder, with a few pictures for the icon views.
fn seed_local(home: &Path) {
    for dir in ["Documents", "Downloads", "Pictures", "projects"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    std::fs::write(home.join("notes.txt"), "call the registrar\n").unwrap();
    std::fs::write(home.join("todo.md"), "- [ ] renew the certificate\n").unwrap();
    for (name, tint) in [
        ("harbour.png", [40, 110, 190]),
        ("meadow.png", [70, 150, 80]),
    ] {
        let picture = image::RgbImage::from_fn(320, 200, |x, y| {
            let shade = |base: u8| base.saturating_add(((x + y) / 6) as u8);
            image::Rgb([shade(tint[0]), shade(tint[1]), shade(tint[2])])
        });
        picture.save(home.join("Pictures").join(name)).unwrap();
        picture.save(home.join(name)).unwrap();
    }
}

pub(super) struct Demo {
    pub(super) backend: Backend,
    pub(super) conn_id: String,
    /// web-02's connection, in the scenes with a second server.
    second: Option<String>,
    _servers: Vec<TestServer>,
    _sessions: Vec<SessionHandle>,
    _runtime: tokio::runtime::Runtime,
}

/// Start the server and the backend, sign in to web-01 and return its connection.
pub(super) fn start_demo(scratch: &Path, with_second: bool) -> Demo {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let remote = scratch.join("remote");
    seed_remote(&remote);
    register(
        &remote,
        SftpServerOptions {
            home: "/home/deploy".into(),
            owner: "deploy".into(),
            group: "deploy".into(),
            ..SftpServerOptions::default()
        },
    );
    let server = runtime.block_on(start_sshd(ServerSpec {
        sftp_root: Some(remote.clone()),
        ..ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password])
    }));
    let mut servers = vec![server];
    if with_second {
        let remote = scratch.join("remote-02");
        seed_second(&remote);
        register(
            &remote,
            SftpServerOptions {
                home: "/home/deploy".into(),
                owner: "deploy".into(),
                group: "deploy".into(),
                ..SftpServerOptions::default()
            },
        );
        servers.push(
            runtime.block_on(start_sshd(ServerSpec {
                sftp_root: Some(remote),
                ..ServerSpec::new()
                    .password("pw")
                    .methods(&[russh::MethodKind::Password])
            })),
        );
    }
    let home = scratch.join("home");
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    seed_local(&home);
    let config: String = servers
        .iter()
        .zip(["web-01", "web-02"])
        .map(|(server, host)| {
            format!(
                "Host {host}\n  HostName 127.0.0.1\n  User deploy\n  Port {}\n",
                server.port()
            )
        })
        .collect();
    // A host nothing answers for: what a side says that could not connect.
    let config = format!("{config}Host db-01\n  HostName 127.0.0.1\n  User postgres\n  Port 1\n");
    std::fs::write(home.join(".ssh/config"), config).unwrap();
    let mut options = BackendOptions::sandbox(scratch.join("data"), &home);
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime
        .block_on(Backend::start(options))
        .expect("the backend starts");
    let sign_in = |target: &str| {
        let connect: TerminalClientMessage = serde_json::from_value(serde_json::json!({
            "op": "connect",
            "profile": { "kind": "ssh", "target": target },
            "cols": 80,
            "rows": 24
        }))
        .unwrap();
        let session = backend.open_session(connect);
        let conn_id = runtime.block_on(async {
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
                        TerminalServerMessage::Ready { conn_id, .. } => break conn_id,
                        TerminalServerMessage::Exit { message, .. } => {
                            panic!("the demo session ended: {message:?}")
                        }
                        _ => {}
                    }
                }
            }
        });
        (session, conn_id)
    };
    let (session, conn_id) = sign_in("web-01");
    let mut sessions = vec![session];
    let second = with_second.then(|| {
        let (session, conn_id) = sign_in("web-02");
        sessions.push(session);
        conn_id
    });
    Demo {
        backend,
        conn_id,
        second,
        _servers: servers,
        _sessions: sessions,
        _runtime: runtime,
    }
}

/// Where the reference screenshot has the file browser: below the top bar and
/// the tab strip, against the right edge.
struct Scene {
    panel: Entity<SftpPanel>,
    workspace: Option<Entity<RemoteEditorWorkspace>>,
    dialogs: Entity<DialogHost>,
    sidebar: bool,
    /// The browser fills the window from the sidebar's rail on, as with "Fill the window".
    filled: bool,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let chrome = div()
            .h(px(if self.filled || self.sidebar {
                58.
            } else {
                93.
            }))
            .flex_none()
            .bg(p.sidebar)
            .border_b_1()
            .border_color(p.divider);
        let body = if self.filled {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(div().w(px(48.)).h_full().flex_none().bg(p.sidebar))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(self.panel.clone()),
                )
        } else if self.sidebar {
            // The sidebar of the documentation shots: the rail, then the panel's card.
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(div().w(px(48.)).h_full().flex_none().bg(p.sidebar))
                .child(
                    div()
                        .w(px(278.))
                        .h_full()
                        .flex_none()
                        .bg(p.sidebar)
                        .border_r_1()
                        .border_color(p.divider)
                        .child(self.panel.clone()),
                )
                .child(div().flex_1().h_full().bg(p.background_default))
        } else if let Some(workspace) = &self.workspace {
            // The documentation shot: the 250px sidebar, the editor in the pane.
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .w(px(251.))
                        .h_full()
                        .flex_none()
                        .bg(p.sidebar)
                        .border_r_1()
                        .border_color(p.divider),
                )
                .child(div().flex_1().min_w_0().h_full().child(workspace.clone()))
                .child(self.panel.clone())
        } else {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(div().flex_1().h_full().bg(p.background_default))
                .child(self.panel.clone())
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background_default)
            .child(chrome)
            .child(body)
            .child(self.dialogs.clone())
    }
}

/// The window's root: a placed scene, or the SFTP window itself.
/// A manual of three A4 pages, written out by hand: a heading, lines of text and three
/// shapes on each.
fn manual_pdf() -> Vec<u8> {
    const PAGES: usize = 3;
    let mut objects: Vec<String> = Vec::new();
    let kids: Vec<String> = (0..PAGES)
        .map(|page| format!("{} 0 R", 5 + 2 * page))
        .collect();
    objects.push("<< /Type /Catalog /Pages 2 0 R >>".into());
    objects.push(format!(
        "<< /Type /Pages /Kids [{}] /Count {PAGES} >>",
        kids.join(" ")
    ));
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Times-Bold >>".into());
    objects.push("<< /Type /Font /Subtype /Type1 /BaseFont /Times-Roman >>".into());
    for page in 0..PAGES {
        let mut content = format!(
            "BT /F1 24 Tf 57 760 Td (Operations manual) Tj ET\n\
             BT /F1 18 Tf 57 720 Td (Chapter {}) Tj ET\n",
            page + 1
        );
        let line = "The quick brown fox jumps over the lazy dog. The quick brown fox jumps over.";
        for row in 0..8 {
            content.push_str(&format!(
                "BT /F2 12 Tf 57 {} Td ({line}) Tj ET\n",
                690 - 14 * row
            ));
        }
        content.push_str(
            "0.24 0.35 1 rg 57 470 100 100 re f\n\
             0.9 0.22 0.21 rg 177 520 m 177 547.6 199.4 570 227 570 c 254.6 570 277 547.6 277 520 c \
             277 492.4 254.6 470 227 470 c 199.4 470 177 492.4 177 520 c f\n\
             0.26 0.63 0.28 rg 297 470 m 397 470 l 347 570 l f\n",
        );
        content.push_str(&format!(
            "0.3 g BT /F2 12 Tf 57 400 Td (Page {} of {PAGES}) Tj ET",
            page + 1
        ));
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
             /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>",
            6 + 2 * page
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut file = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(file.len());
        file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = file.len();
    file.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in offsets {
        file.push_str(&format!("{offset:010} 00000 n \n"));
    }
    file.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    file.into_bytes()
}

enum Wrapper {
    Scene(Entity<Scene>),
    Window(Entity<SftpWindow>),
    Preview(Entity<FilePreviewPage>),
}

impl Render for Wrapper {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self {
            Wrapper::Scene(scene) => div().size_full().child(scene.clone()),
            Wrapper::Window(window) => div().size_full().child(window.clone()),
            Wrapper::Preview(page) => div().size_full().child(page.clone()),
        }
    }
}

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_else(|_| "sftp".into());
    let demo = start_demo(scratch.path(), scene == "sides");
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Mode::Dark,
        _ => Mode::Light,
    };
    let fullscreen = std::env::var("MUXUS_WINDOW").as_deref() == Ok("fullscreen");
    let backend = demo.backend.clone();
    let conn_id = demo.conn_id.clone();
    let second = demo.second.clone();
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx: &mut App| {
            muxus_ui::init(mode, cx);
            services::init(
                backend.clone(),
                std::rc::Rc::new(|status, message, details, _| {
                    eprintln!("[{status:?}] {message} {}", details.unwrap_or_default());
                }),
                cx,
            );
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
            let conn_id = conn_id.clone();
            let second = second.clone();
            let scene = scene.clone();
            let opening = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                if scene == "window" {
                    let launch = SftpWindowLaunch {
                        conn_id: conn_id.clone(),
                        title: "web-01".into(),
                        path: "/home/deploy".into(),
                    };
                    let root = cx.new(|cx| SftpWindow::new(launch, window, cx));
                    // `MUXUS_SFTP_OPEN=a,b`: files open beside the browser, the last one in
                    // front; a name ending in `?` is only looked at.
                    if let Ok(names) = std::env::var("MUXUS_SFTP_OPEN") {
                        root.update(cx, |root, cx| {
                            for name in names.split(',') {
                                let (name, looked_at) = match name.strip_suffix('?') {
                                    Some(name) => (name, true),
                                    None => (name, false),
                                };
                                let path = format!("/home/deploy/{name}");
                                root.open_file(path, looked_at, window, cx);
                            }
                        });
                    }
                    return cx.new(|_| Wrapper::Window(root));
                }
                if scene == "preview" {
                    // `MUXUS_PREVIEW`: `picture`, `font`, `pdf`, or `binary` (a file the editor
                    // turned down).
                    let shown = std::env::var("MUXUS_PREVIEW").unwrap_or_default();
                    let own = std::env::var("MUXUS_PREVIEW_FILE").ok().and_then(|file| {
                        let name = Path::new(&file).file_name()?.to_str()?.to_string();
                        Some(&*name.leak())
                    });
                    let (name, refused) = match shown.as_str() {
                        _ if own.is_some() => (own.unwrap_or_default(), None),
                        "font" => ("JetBrainsMono-BoldItalic.ttf", None),
                        "pdf" => ("manual.pdf", None),
                        "binary" => (
                            "backup.tar.gz",
                            Some(Refused {
                                code: Some("EDITOR_BINARY_FILE".into()),
                                message: "binary files cannot be opened in the editor".into(),
                            }),
                        ),
                        _ => ("harbour.png", None),
                    };
                    let request = FilePreviewRequest {
                        conn_id: Some(conn_id.clone()),
                        path: format!("/home/deploy/{name}"),
                        host: Some("web-01".into()),
                        refused,
                        hooks: PreviewHooks {
                            show_as_text: None,
                            close: Some(std::rc::Rc::new(|_, _| {})),
                            ..PreviewHooks::default()
                        },
                    };
                    // `MUXUS_AUDIO`: what is done in the player of a sound file once the file is
                    // read, in order: `play` (or pause), `seek:<seconds>`, `run:<milliseconds>`
                    // (so much of the sound is heard), `volume:<0 to 1>`, `mute`,
                    // `rate:<speed>`, `menu`, `speeds`, `pip` (a film's small window), `over:<play|timeline|volume|slider|more|none>`
                    // (the pointer is there). The sound plays to nobody, against a clock that
                    // only `run` moves, so a picture of it is the same each time.
                    let audio = std::env::var("MUXUS_AUDIO").ok();
                    let clock = std::sync::Arc::new(std::sync::Mutex::new(None::<SinkProbe>));
                    if audio.is_some() {
                        let clock = clock.clone();
                        cx.set_global(SoundOutput(std::sync::Arc::new(move |format| {
                            let (sink, probe) = ClockSink::manual(format);
                            *clock.lock().unwrap() = Some(probe);
                            Box::new(sink)
                        })));
                    }
                    let page = cx.new(|cx| FilePreviewPage::new(request, cx));
                    if let Some(steps) = audio {
                        let page = page.clone();
                        cx.spawn(async move |cx| {
                            let pause = async |cx: &mut muxus_ui::gpui_kit::AsyncApp, ms: u64| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(ms))
                                    .await;
                            };
                            let player = loop {
                                pause(cx, 100).await;
                                let player = cx.update(|cx| page.read(cx).player());
                                if let Some(player) = player
                                    && cx.update(|cx| player.read(cx).is_ready())
                                {
                                    break player;
                                }
                            };
                            for step in steps.split(',') {
                                pause(cx, 400).await;
                                let (step, value) = step.split_once(':').unwrap_or((step, ""));
                                if step == "run" {
                                    // In small steps: the player's thread feeds the sink as
                                    // the sink's clock goes on.
                                    let total = value.parse::<u64>().unwrap_or_default();
                                    for _ in 0..total / 20 {
                                        if let Some(probe) = clock.lock().unwrap().as_ref() {
                                            probe.advance(std::time::Duration::from_millis(20));
                                        }
                                        pause(cx, 25).await;
                                    }
                                    continue;
                                }
                                player.update(cx, |player, cx| match step {
                                    "play" => player.toggle_play(cx),
                                    "seek" => player.seek(value.parse().unwrap_or_default(), cx),
                                    "volume" => player.set_volume(value.parse().unwrap_or(1.), cx),
                                    "mute" => player.toggle_mute(cx),
                                    "rate" => player.set_rate(value.parse().unwrap_or(1.), cx),
                                    "menu" => player.toggle_menu(cx),
                                    "pip" => player.picture_in_picture(cx),
                                    "speeds" => player.show_speeds(false, cx),
                                    "over" => player.point_at(
                                        match value {
                                            "play" => Some(Part::Play),
                                            "timeline" => Some(Part::Timeline),
                                            "volume" => Some(Part::Mute),
                                            "slider" => Some(Part::Volume),
                                            "more" => Some(Part::More),
                                            _ => None,
                                        },
                                        cx,
                                    ),
                                    _ => {}
                                });
                            }
                        })
                        .detach();
                    }
                    // `MUXUS_PDF`: what is done in the reader once it is there, in order:
                    // `menu`, `fit`, `sidebar`, `two`, `rotate`, `zoom-in`, `zoom-out`,
                    // `page:<number>`, `properties`, `password:<typed>`, `submit`.
                    if let Ok(steps) = std::env::var("MUXUS_PDF") {
                        let page = page.clone();
                        cx.spawn(async move |cx| {
                            let reader = loop {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(100))
                                    .await;
                                let reader = cx.update(|cx| page.read(cx).reader());
                                if let Some(reader) = reader {
                                    break reader;
                                }
                            };
                            for step in steps.split(',') {
                                // Each step sees the room the one before it left.
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(400))
                                    .await;
                                reader.update(cx, |reader, cx| match step {
                                    "menu" => reader.toggle_menu(cx),
                                    "fit" => reader.toggle_fit(cx),
                                    "sidebar" => reader.toggle_sidebar(cx),
                                    "two" => reader.toggle_two_pages(cx),
                                    "rotate" => reader.rotate(cx),
                                    "zoom-in" => reader.zoom_in(cx),
                                    "zoom-out" => reader.zoom_out(cx),
                                    "properties" => reader.show_properties(true, cx),
                                    "submit" => reader.submit_password(cx),
                                    _ if step.starts_with("password:") => {
                                        reader.type_password(&step["password:".len()..], cx);
                                    }
                                    _ => {
                                        let number = step
                                            .strip_prefix("page:")
                                            .and_then(|number| number.parse::<usize>().ok());
                                        if let Some(number) = number {
                                            reader.go_to_page(number.saturating_sub(1), cx);
                                        }
                                    }
                                });
                            }
                        })
                        .detach();
                    }
                    return cx.new(|_| Wrapper::Preview(page));
                }
                let filled = scene == "sides";
                let local = scene == "local";
                let sidebar = scene == "sidebar" || local;
                let view = std::env::var("MUXUS_SFTP_VIEW")
                    .ok()
                    .and_then(|view| FileBrowserView::parse(&view));
                let mut panel_options = SftpPanelOptions::new(if local {
                    muxus_ssh::sftp::LOCAL_FILES_CONNECTION.to_string()
                } else {
                    conn_id.clone()
                });
                panel_options.host_label = Some(if local { "bash" } else { "web-01" }.into());
                panel_options.opens_in_new_window = true;
                if sidebar || filled {
                    panel_options.in_sidebar = true;
                    panel_options.follow_toggle = true;
                    panel_options.follow_terminal_folder = true;
                    panel_options.full_toggle = true;
                    panel_options.full = filled;
                }
                if view == Some(FileBrowserView::Tree) && !local {
                    panel_options.place = Some(SftpPlace {
                        path: "/home/deploy".into(),
                        expanded: vec!["conf".into(), "logs".into()],
                        followed_path: None,
                    });
                }
                let panel = cx.new(|cx| SftpPanel::new(panel_options, window, cx));
                panel.update(cx, |panel, cx| {
                    if let Some(view) = view {
                        panel.set_view(view, cx);
                    }
                    if let Ok(names) = std::env::var("MUXUS_SFTP_SELECT") {
                        for (index, name) in names.split(',').enumerate() {
                            let gesture = if index == 0 {
                                SftpSelectGesture::Only
                            } else {
                                SftpSelectGesture::Toggle
                            };
                            panel.select_with(name, gesture, cx);
                        }
                    }
                });
                // `MUXUS_SFTP_RENAME=1`: the prompt that renames the selected entry, once the
                // folder is listed.
                if std::env::var("MUXUS_SFTP_RENAME").is_ok() {
                    let panel = panel.clone();
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(1500))
                            .await;
                        let _ = handle.update(cx, |_, window, cx| {
                            panel.update(cx, |panel, cx| panel.rename_selected(window, cx));
                        });
                    })
                    .detach();
                }
                let beside = std::env::var("MUXUS_SFTP_SECOND").ok();
                if let Some(alias) = beside
                    .as_deref()
                    .and_then(|side| side.strip_prefix("host:"))
                {
                    let host = FileSideHost {
                        key: format!("ssh:{alias}"),
                        label: alias.into(),
                        profile: muxus_core::protocol::SshProfile::new(alias),
                    };
                    let side = panel.read(cx).side_store().clone();
                    side.update(cx, |side, cx| side.show_host(host, None, cx));
                    panel.update(cx, |panel, cx| panel.set_second_side(true, cx));
                } else if filled || beside.is_some() {
                    if let Some(second) = second.clone() {
                        let side = panel.read(cx).side_store().clone();
                        side.update(cx, |side, cx| {
                            side.show_session(
                                &FileSideSession {
                                    conn_id: second,
                                    label: "web-02".into(),
                                    profile: None,
                                    tab_id: None,
                                },
                                cx,
                            )
                        });
                    }
                    panel.update(cx, |panel, cx| panel.set_second_side(true, cx));
                }
                if std::env::var("MUXUS_SFTP_PICKER").is_ok() {
                    // Under the button that changes what the second side shows.
                    let panel = panel.clone();
                    window.defer(cx, move |window, cx| {
                        panel.update(cx, |panel, cx| {
                            panel.open_side_picker(point(px(16.), px(92.)), window, cx)
                        });
                    });
                }
                let dialogs = cx.new(|_| DialogHost::new());
                sftp::local_open::install_dialog_host(dialogs.clone(), cx);
                let workspace = (scene == "remote-editor").then(|| {
                    let mut options = RemoteEditorOptions::new(
                        "tab-web-01",
                        EditorSource::Sftp(Some(conn_id.clone())),
                    );
                    options.active = true;
                    cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx))
                });
                if let Some(workspace) = workspace.clone() {
                    let target = workspace.clone();
                    window
                        .subscribe(&panel, cx, move |_, event: &SftpPanelEvent, window, cx| {
                            if let SftpPanelEvent::OpenFile(path)
                            | SftpPanelEvent::PreviewFile(path) = event
                            {
                                target.update(cx, |workspace, cx| {
                                    workspace.open(path.clone(), window, cx)
                                });
                            }
                        })
                        .detach();
                    // As the shot does: double-click docker-compose.yml.
                    let name = std::env::var("MUXUS_EDITOR_FILE")
                        .ok()
                        .and_then(|file| {
                            Some(Path::new(&file).file_name()?.to_string_lossy().into_owned())
                        })
                        .unwrap_or_else(|| "docker-compose.yml".into());
                    workspace.update(cx, |workspace, cx| {
                        workspace.open(format!("/home/deploy/{name}"), window, cx)
                    });
                    panel.update(cx, |panel, cx| panel.select(&name, cx));
                }
                let scene = cx.new(|_| Scene {
                    panel,
                    workspace,
                    dialogs,
                    sidebar,
                    filled,
                });
                cx.new(|_| Wrapper::Scene(scene))
            });
            muxus_ui::widgets::window_frame::open_or_quit(opening, cx);
        });
    drop(demo);
}
