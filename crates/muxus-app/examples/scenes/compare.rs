//! The compare dialog (`CompareDialog.tsx`) with two texts in it, as Monaco's diff editor
//! shows them in the dialog's frame. Nothing is read and nothing touches the real home
//! directory.
//!
//! ```text
//! hack/shot.sh --size 1420x880 out.png -- target/debug/examples/scenes compare
//! ```
//!
//! `MUXUS_SCENE`: `side` (default), `folds` (two changes far apart, what lies between
//! them folded away), `long` (lines longer than the view, which go on in the next row),
//! `mixed` (lines only one side has), `hunks` (changes with lines put in between them), `tall` (more lines than fit; `tall-scrolled` 100px
//! down), each also as one column (`inline`, `folds-inline`,
//! ...), and `one` (only the first text yet). `MUXUS_THEME=dark` for the dark variant.

use std::rc::Rc;

use muxus_app::features::compare::sources::CompareText;
use muxus_app::features::compare::view::{
    CompareDialog, CompareEnv, CompareRemote, CompareTerminal, open_compare_dialog,
};
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    point, px,
};
use muxus_ui::theme::ActiveTheme;

use crate::support::scene;

/// No terminal and no host to pick a second text from.
struct Nothing;

impl CompareEnv for Nothing {
    fn terminals(&self, _: &App) -> Vec<CompareTerminal> {
        Vec::new()
    }

    fn terminal_text(&self, _: &str, _: bool, _: &App) -> Option<String> {
        None
    }

    fn remote_hosts(&self, _: &App) -> Vec<CompareRemote> {
        Vec::new()
    }
}

struct Scene {
    dialog: Entity<CompareDialog>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .relative()
            .bg(cx.theme().palette.background_default)
            .child(self.dialog.clone())
    }
}

pub fn main() {
    let which = scene::scene("side");
    let scratch = tempfile::tempdir().unwrap();
    let (backend, _runtime) = scene::demo_backend(scratch.path());
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let (backend, which) = (backend.clone(), which.clone());
            scene::open(cx, move |window, cx| {
                let inline = which.ends_with("inline");
                let (before, after) = match which.trim_end_matches("inline").trim_end_matches('-') {
                    "folds" => (
                        include_str!("texts/folds.before.txt"),
                        include_str!("texts/folds.after.txt"),
                    ),
                    "long" => (
                        include_str!("texts/long.before.txt"),
                        include_str!("texts/long.after.txt"),
                    ),
                    "tall" | "tall-scrolled" => (
                        include_str!("texts/tall.before.txt"),
                        include_str!("texts/tall.after.txt"),
                    ),
                    "mixed" => (
                        include_str!("texts/mixed.before.txt"),
                        include_str!("texts/mixed.after.txt"),
                    ),
                    "hunks" => (
                        include_str!("texts/hunks.before.txt"),
                        include_str!("texts/hunks.after.txt"),
                    ),
                    _ => (
                        include_str!("texts/compose.before.txt"),
                        include_str!("texts/compose.after.txt"),
                    ),
                };
                let side = |label: &str, text: &str| CompareText {
                    label: label.into(),
                    text: text.into(),
                    remote: None,
                };
                let dialog = open_compare_dialog(
                    backend,
                    Rc::new(Nothing),
                    side("web-01 \u{b7} docker-compose.yml", before),
                    window,
                    cx,
                );
                dialog.update(cx, |dialog, cx| {
                    if which != "one" {
                        dialog.compare_with(side("web-02 \u{b7} docker-compose.yml", after), cx);
                    }
                    dialog.set_inline(inline, cx);
                });
                if which == "tall-scrolled" {
                    // 100px down, once the editors are there.
                    let dialog = dialog.downgrade();
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(400))
                            .await;
                        cx.update(|cx| {
                            let editors = dialog
                                .upgrade()
                                .and_then(|dialog| dialog.read(cx).diff())
                                .and_then(|diff| diff.read(cx).editors());
                            if let Some((_, editor)) = editors {
                                editor.update(cx, |state, cx| {
                                    state.set_scroll_offset(point(px(0.), px(-100.)), cx);
                                });
                            }
                        });
                    })
                    .detach();
                }
                cx.new(|_| Scene { dialog }).into()
            });
        });
}
