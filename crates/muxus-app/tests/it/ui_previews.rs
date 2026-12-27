//! Files shown as themselves in the editor's strip, on a live SFTP connection: a picture's
//! tab, a drawing that is also text, and the page of a file the editor turns down.

use crate::support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext, WindowHandle};
use muxus_app::features::sftp::editor::workspace::{
    EditorSource, RemoteEditorOptions, RemoteEditorWorkspace,
};
use muxus_app::features::sftp::file_preview::{EditorRefusal, FileFallbackReason};
use muxus_app::features::sftp::pdf_view::{PdfStage, PdfViewEvent};
use muxus_app::features::sftp::preview_page::{FilePreviewPage, PreviewState};
use muxus_app::features::sftp::preview_tab::open_preview;
use muxus_app::features::sftp::sound::sink::ClockSink;
use muxus_app::features::sftp::sound_view::SoundOutput;
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Window, div,
};
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

struct Scene {
    editor: Entity<RemoteEditorWorkspace>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().child(self.editor.clone())
    }
}

const DRAWING: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"8\" height=\"8\"/>\n";

fn seed(root: &std::path::Path) {
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    std::fs::write(root.join("shot.png"), png).unwrap();
    std::fs::write(root.join("logo.svg"), DRAWING).unwrap();
    std::fs::write(root.join("app.bin"), [0u8, 159, 146, 150, 0, 1, 2, 3]).unwrap();
    std::fs::write(root.join("notes.txt"), "keep me\n").unwrap();
    std::fs::write(
        root.join("manual.pdf"),
        include_bytes!("../fixtures/previews/titled.pdf"),
    )
    .unwrap();
    std::fs::write(root.join("torn.pdf"), "%PDF-1.7\nno more than this\n").unwrap();
    std::fs::write(
        root.join("tone.wav"),
        include_bytes!("../fixtures/previews/tone.wav"),
    )
    .unwrap();
    std::fs::write(
        root.join("film.mp4"),
        include_bytes!("../fixtures/previews/film.mp4"),
    )
    .unwrap();
    // No sound at all under the name of one.
    let noise: Vec<u8> = (0..4096u32).map(|at| (at * 31 % 251) as u8).collect();
    std::fs::write(root.join("noise.mp3"), noise).unwrap();
}

fn open_files(fx: &Fixture, paths: &[&str], cx: &mut TestAppContext) -> WindowHandle<Scene> {
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let conn = fx.conn_id.clone();
    let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
    cx.add_window(move |window, cx| {
        let mut options = RemoteEditorOptions::new("tab-1", EditorSource::Sftp(Some(conn)));
        options.active_path = paths.first().cloned();
        options.paths = paths;
        options.active = true;
        let editor = cx.new(|cx| RemoteEditorWorkspace::new(options, window, cx));
        Scene { editor }
    })
}

/// The page of `path` once it shows something other than its progress.
fn page(path: &'static str, cx: &mut TestAppContext) -> (Entity<FilePreviewPage>, PreviewState) {
    let mut found = None;
    wait_until(cx, Duration::from_secs(20), path, |cx| {
        found = cx.update(|cx| {
            let page = open_preview("tab-1", path, cx)?;
            let state = page.read(cx).state();
            (state != PreviewState::Loading).then_some((page, state))
        });
        found.is_some()
    });
    found.expect("the page")
}

fn front_text(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Option<String> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).front_text(cx))
        .unwrap()
}

fn open_paths(window: WindowHandle<Scene>, cx: &mut TestAppContext) -> Vec<String> {
    window
        .update(cx, |scene, _, cx| scene.editor.read(cx).paths().to_vec())
        .unwrap()
}

/// A picture is a tab among the files: it is fetched and drawn, never read as text, and
/// its close button closes the tab.
#[gpui::test]
fn a_picture_is_a_tab_among_the_files(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let window = open_files(&fx, &["/shot.png", "/notes.txt"], cx);
    let (shown, state) = page("/shot.png", cx);
    assert_eq!(state, PreviewState::Picture);
    assert_eq!(front_text(window, cx), None);
    cx.update(|cx| {
        let shown = shown.read(cx);
        assert_eq!(shown.detail().as_deref(), Some("3 × 2"));
        // Nothing to edit as text, and nothing unsaved beside it.
        let unsaved = shown.hooks().unsaved.clone().expect("the tab says");
        assert!(!unsaved(cx));
    });
    let close = cx.update(|cx| {
        shown
            .read(cx)
            .hooks()
            .close
            .clone()
            .expect("a way to close")
    });
    window
        .update(cx, |_, window, cx| close(window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(open_paths(window, cx), ["/notes.txt"]);
    cx.update(|cx| assert!(open_preview("tab-1", "/notes.txt", cx).is_none()));
}

/// A PDF is a tab with the reader in it, which opens the document itself.
#[gpui::test]
fn a_pdf_is_a_tab_with_its_reader(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let _window = open_files(&fx, &["/manual.pdf"], cx);
    let (shown, state) = page("/manual.pdf", cx);
    assert_eq!(state, PreviewState::Document);
    let reader = cx.update(|cx| shown.read(cx).reader()).expect("the reader");
    wait_until(cx, Duration::from_secs(20), "the document", |cx| {
        reader.read_with(cx, |reader, _| reader.stage()) == PdfStage::Open
    });
    reader.read_with(cx, |reader, _| {
        assert_eq!(reader.title(), "Operations manual");
        assert_eq!(reader.page_count(), 3);
    });
}

/// A video file is a tab with its player, and the page's header says the size of its
/// pictures once the file is open.
#[gpui::test]
fn a_video_file_is_a_tab_with_its_player(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    // The sound plays to nobody.
    cx.update(|cx| {
        cx.set_global(SoundOutput(Arc::new(|format| {
            Box::new(ClockSink::system(format))
        })));
    });
    let _window = open_files(&fx, &["/film.mp4"], cx);
    let (shown, state) = page("/film.mp4", cx);
    assert_eq!(state, PreviewState::Video);
    wait_until(cx, Duration::from_secs(20), "the film", |cx| {
        shown.read_with(cx, |shown, cx| {
            shown.detail().as_deref() == Some("640 × 360")
                && shown
                    .player()
                    .is_some_and(|controls| controls.read(cx).is_ready())
        })
    });
    let controls = cx
        .update(|cx| shown.read(cx).player())
        .expect("the controls");
    controls.read_with(cx, |controls, _| {
        assert!(controls.is_film());
        assert_eq!(controls.state().duration, 2.);
    });
}

/// A sound file is a tab with the client's column: its icon, its name and the player, which
/// reads the file and can play it.
#[gpui::test]
fn a_sound_file_is_a_tab_with_its_player(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    // The sound plays to nobody.
    cx.update(|cx| {
        cx.set_global(SoundOutput(Arc::new(|format| {
            Box::new(ClockSink::system(format))
        })));
    });
    let window = open_files(&fx, &["/tone.wav"], cx);
    let (shown, state) = page("/tone.wav", cx);
    assert_eq!(state, PreviewState::Sound);
    let player = cx.update(|cx| shown.read(cx).player()).expect("the player");
    wait_until(cx, Duration::from_secs(20), "the sound", |cx| {
        player.read_with(cx, |player, _| player.is_ready())
    });
    assert_eq!(
        player.read_with(cx, |player, _| player.state().duration),
        1.
    );
    // The column in the middle of the page: 16 between the icon, the name and the player.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    let place = |visual: &mut VisualTestContext, name: &'static str| {
        let place = visual
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"));
        (
            f32::from(place.origin.x),
            f32::from(place.origin.y),
            f32::from(place.size.width),
            f32::from(place.size.height),
        )
    };
    let room = place(&mut visual, "preview-sound");
    let icon = place(&mut visual, "preview-sound-icon");
    let name = place(&mut visual, "preview-sound-name");
    let panel = place(&mut visual, "sound-player");
    assert_eq!((icon.2, icon.3), (19., 19.));
    assert_eq!((panel.2, panel.3), (460., 54.));
    assert!((name.3 - 18.59).abs() <= 0.5, "the name is {} high", name.3);
    assert!((name.1 - (icon.1 + icon.3 + 16.)).abs() <= 0.5);
    assert!((panel.1 - (name.1 + name.3 + 16.)).abs() <= 0.5);
    assert!((panel.0 + panel.2 / 2. - (room.0 + room.2 / 2.)).abs() <= 0.5);
    assert!((icon.0 + icon.2 / 2. - (room.0 + room.2 / 2.)).abs() <= 0.5);
    let column = icon.3 + 16. + name.3 + 16. + panel.3;
    assert!((icon.1 - (room.1 + (room.3 - column) / 2.)).abs() <= 0.5);
}

/// A file nothing here decodes gets the page of one that could not be shown, as the
/// client's player has it (`onFailed`).
#[gpui::test]
fn a_sound_file_nothing_decodes_cannot_be_shown(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let _window = open_files(&fx, &["/noise.mp3"], cx);
    let (noise, _) = page("/noise.mp3", cx);
    wait_until(cx, Duration::from_secs(20), "the failure", |cx| {
        noise.read_with(cx, |page, _| page.state())
            == PreviewState::Fallback(FileFallbackReason::PreviewFailed)
    });
    assert_eq!(cx.update(|cx| noise.read(cx).player()), None);
}

/// A file that is no PDF has the reader say so, and **Reload** there fetches it again.
#[gpui::test]
fn the_readers_reload_fetches_the_file_again(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let _window = open_files(&fx, &["/torn.pdf"], cx);
    let (torn, state) = page("/torn.pdf", cx);
    assert_eq!(state, PreviewState::Document);
    let first = cx.update(|cx| torn.read(cx).reader()).expect("the reader");
    wait_until(cx, Duration::from_secs(20), "the failure", |cx| {
        first.read_with(cx, |reader, _| reader.stage()) == PdfStage::Failed
    });
    // The file is whole by now: fetched again, it opens in a reader of its own.
    std::fs::write(
        fx.remote.join("torn.pdf"),
        include_bytes!("../fixtures/previews/titled.pdf"),
    )
    .unwrap();
    cx.update(|cx| first.update(cx, |_, cx| cx.emit(PdfViewEvent::Reload)));
    let mut second = None;
    wait_until(cx, Duration::from_secs(20), "the second reader", |cx| {
        second = cx
            .update(|cx| torn.read(cx).reader())
            .filter(|reader| reader.entity_id() != first.entity_id());
        second.is_some()
    });
    let second = second.unwrap();
    wait_until(cx, Duration::from_secs(20), "the document", |cx| {
        second.read_with(cx, |reader, _| reader.stage()) == PdfStage::Open
    });
}

/// A drawing is a picture and text at once: **Edit as text** opens its source in the editor.
#[gpui::test]
fn a_drawing_is_shown_and_its_text_edited_on_request(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let window = open_files(&fx, &["/logo.svg"], cx);
    let (shown, state) = page("/logo.svg", cx);
    assert_eq!(state, PreviewState::Picture);
    // A drawing has the size it says it has, as the engine's `naturalWidth` is.
    assert_eq!(
        shown.read_with(cx, |shown, _| shown.detail()).as_deref(),
        Some("8 × 8")
    );
    let as_text = cx.update(|cx| {
        shown
            .read(cx)
            .hooks()
            .show_as_text
            .clone()
            .expect("as text")
    });
    window
        .update(cx, |_, window, cx| as_text(window, cx))
        .unwrap();
    wait_until(cx, Duration::from_secs(20), "the drawing's text", |cx| {
        front_text(window, cx).as_deref() == Some(DRAWING)
    });
    assert_eq!(open_paths(window, cx), ["/logo.svg"]);
}

/// What the editor turns down for what it is gets the page that offers it to other
/// programs, in the file's tab.
#[gpui::test]
fn a_file_the_editor_turns_down_keeps_its_tab_with_the_ways_out(cx: &mut TestAppContext) {
    let fx = Fixture::start(seed);
    let window = open_files(&fx, &["/app.bin"], cx);
    let (shown, state) = page("/app.bin", cx);
    assert_eq!(
        state,
        PreviewState::Fallback(FileFallbackReason::Editor(EditorRefusal::Binary))
    );
    assert_eq!(open_paths(window, cx), ["/app.bin"]);
    // **Reload** asks the file's server again, which turns it down again.
    window
        .update(cx, |_, window, cx| {
            shown.update(cx, |page, cx| page.reload(window, cx))
        })
        .unwrap();
    let first = shown.entity_id();
    drop(shown);
    wait_until(cx, Duration::from_secs(20), "the second answer", |cx| {
        cx.update(|cx| {
            open_preview("tab-1", "/app.bin", cx).is_some_and(|page| page.entity_id() != first)
        })
    });
    assert_eq!(
        page("/app.bin", cx).1,
        PreviewState::Fallback(FileFallbackReason::Editor(EditorRefusal::Binary))
    );
}
