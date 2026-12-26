//! The questions asked before something changes in a host's tmux: **New tmux session…**,
//! **Rename…** and **End session…**, over the app's background. Nothing is asked of any
//! tmux and nothing touches the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=end out.png -- \
//!     target/debug/examples/scenes tmux
//! ```
//!
//! `MUXUS_SCENE`: `new` (default, on the host build-01), `new-local` (on this computer),
//! `rename`, `end` (a session of three terminals), `end-one` (of one).
//! `MUXUS_THEME=dark` for the dark variant.

use crate::support::scene;

use muxus_app::features::tmux::dialogs::{TmuxDialog, TmuxQuestion};
use muxus_app::features::tmux::records::ListedHost;
use muxus_core::tmux::{SessionServer, TmuxPane, TmuxSession, TmuxWindow};
use muxus_ui::gpui_kit::AppContext;

fn pane(id: &str, process: &str) -> TmuxPane {
    TmuxPane {
        id: format!("1796800000{id}"),
        label: process.into(),
        named: None,
        title: None,
        titled: None,
        process: Some(process.into()),
        cwd: None,
        columns: None,
        rows: None,
        status: None,
    }
}

/// A session named deploy, with as many windows of one pane as there are programs.
fn deploy(programs: &[&str]) -> TmuxSession {
    TmuxSession {
        id: "1796800000$0".into(),
        label: "deploy".into(),
        server: Some(SessionServer::Tmux),
        active_window: None,
        windows: programs
            .iter()
            .enumerate()
            .map(|(at, program)| TmuxWindow {
                id: format!("1796800000@{at}"),
                label: (*program).into(),
                named: None,
                focused: None,
                terminals: vec![pane(&format!("%{at}"), program)],
                layout: None,
            })
            .collect(),
    }
}

pub fn main() {
    let which = scene::scene("new");
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let which = which.clone();
            scene::open(cx, move |window, cx| {
                let question = match which.as_str() {
                    "rename" => TmuxQuestion::RenameSession {
                        session: deploy(&["bash"]),
                    },
                    "end" => TmuxQuestion::EndSession {
                        session: deploy(&["bash", "tail", "less"]),
                    },
                    "end-one" => TmuxQuestion::EndSession {
                        session: deploy(&["bash"]),
                    },
                    "new-local" => TmuxQuestion::NewSession {
                        host: ListedHost::local(),
                    },
                    _ => TmuxQuestion::NewSession {
                        host: ListedHost::remote(
                            "config:build-01",
                            "build-01",
                            serde_json::json!({ "kind": "ssh", "target": "build-01", "useConfig": true }),
                        ),
                    },
                };
                cx.new(|cx| TmuxDialog::new(question, window, cx)).into()
            });
        });
}
