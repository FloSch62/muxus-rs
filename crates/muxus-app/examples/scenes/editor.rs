//! The file editor alone, placed where the documentation's picture has it
//! (`remote-editor.png` of 0.18: the session's tab, 1079×750 at 334,97), against the
//! in-process SSH/SFTP server of the `sftp` scenes.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=remote-editor out.png -- \
//!     target/debug/examples/scenes editor
//! ```
//!
//! `MUXUS_SCENE`: `remote-editor` (`docker-compose.yml` in front, as the picture),
//! `preview` (the file is only being looked at: its tab is slanted, and `README.md` is kept
//! beside it), `position` (`deploy.sh` opened at line 4, column 3, as a terminal link does).
//! `MUXUS_THEME=dark` for the dark variants; `MUXUS_EDITOR_FILE=<local file>` opens that file
//! instead. Everything lives in a scratch folder; nothing touches the real home directory.

use std::path::Path;

use muxus_app::features::sftp::dialogs::DialogHost;
use muxus_app::features::sftp::editor::tabs::EditorPosition;
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorEvent, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::{self, services};
use muxus_ui::gpui_kit::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions, div, point, px, size,
};
use muxus_ui::theme::{ActiveTheme, Mode};

use super::sftp::start_demo;

/// The window around the editor: the picture's chrome is left blank.
struct Scene {
    workspace: Entity<RemoteEditorWorkspace>,
    dialogs: Entity<DialogHost>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        div()
            .size_full()
            .relative()
            .bg(p.sidebar)
            .child(
                div()
                    .absolute()
                    .left(px(334.))
                    .top(px(97.))
                    .w(px(1079.))
                    .h(px(750.))
                    .child(self.workspace.clone()),
            )
            .child(self.dialogs.clone())
    }
}

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let demo = start_demo(scratch.path());
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_else(|_| "remote-editor".into());
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Mode::Dark,
        _ => Mode::Light,
    };
    let fullscreen = std::env::var("MUXUS_WINDOW").as_deref() == Ok("fullscreen");
    let backend = demo.backend.clone();
    let conn_id = demo.conn_id.clone();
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
            let scene = scene.clone();
            let opening = muxus_ui::gpui_kit::open_window(options, cx, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                let dialogs = cx.new(|_| DialogHost::new());
                sftp::local_open::install_dialog_host(dialogs.clone(), cx);
                let named = std::env::var("MUXUS_EDITOR_FILE").ok().and_then(|file| {
                    Some(Path::new(&file).file_name()?.to_string_lossy().into_owned())
                });
                let file = |name: &str| format!("/home/deploy/{name}");
                let mut options = RemoteEditorOptions::new(
                    "tab-web-01",
                    EditorSource::Sftp(Some(conn_id.clone())),
                );
                options.active = true;
                options.terminal_entry = true;
                match scene.as_str() {
                    "preview" => {
                        options.paths = vec![file("README.md"), file("docker-compose.yml")];
                        options.active_path = Some(file("docker-compose.yml"));
                        options.preview_path = Some(file("docker-compose.yml"));
                    }
                    "position" => {
                        options.paths = vec![file("deploy.sh")];
                        options.active_path = Some(file("deploy.sh"));
                        options.position = Some(EditorPosition {
                            line_number: 4,
                            column: 3,
                        });
                    }
                    _ => {
                        let name = named.unwrap_or_else(|| "docker-compose.yml".into());
                        options.paths = vec![file(&name)];
                        options.active_path = Some(file(&name));
                    }
                }
                let workspace = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
                // The tab around the editor: it lists the files the editor closed or opened.
                window
                    .subscribe(&workspace, cx, |workspace, event, window, cx| {
                        if let RemoteEditorEvent::Open(path) = event {
                            let path = path.clone();
                            workspace.update(cx, |workspace, cx| workspace.open(path, window, cx));
                        }
                    })
                    .detach();
                cx.new(|_| Scene { workspace, dialogs })
            });
            muxus_ui::widgets::window_frame::open_or_quit(opening, cx);
        });
    drop(demo);
}
