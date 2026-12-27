//! The comparison of two texts in a headless window: each text is an editor that cannot be
//! changed, with a cursor, a selection and copying, the two scroll together, folded stretches
//! open, and the sliders show under the pointer and scroll when they are dragged.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px, size,
};
use muxus_app::features::compare::diff_editor::{DiffEditor, DiffLook};
use muxus_app::features::compare::diff_layout::DiffMode;
use muxus_app::features::compare::diff_scroll::slider;
use muxus_app::features::compare::sources::CompareText;
use muxus_app::features::compare::view::{
    CompareDialog, CompareEnv, CompareRemote, CompareTerminal, open_compare_dialog,
};
use muxus_session::{Backend, BackendOptions, RuntimeChoice};
use muxus_ui::gpui_kit::base::input::EditorState;
use muxus_ui::gpui_kit::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
};

use crate::support::{allow_backend_threads, init_ui};

const ORIGINAL: usize = 0;
const MODIFIED: usize = 1;

struct Scene {
    diff: Entity<DiffEditor>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.diff.clone())
    }
}

/// Eighty lines under a first one: the fifth is long and changed, the fortieth is changed.
fn texts() -> (String, String) {
    let (mut before, mut after) = (String::from("root:\n"), String::from("root:\n"));
    let tail = "word ".repeat(60);
    for n in 1..=80 {
        let line = format!("  key{n:03}: value {}\n", n * 7);
        match n {
            5 => {
                before.push_str(&format!(
                    "  key005: value 35 with a tail {}\n",
                    tail.trim_end()
                ));
                after.push_str(&format!(
                    "  key005: value 36 with a tail {}\n",
                    tail.trim_end()
                ));
            }
            40 => {
                before.push_str(&line);
                after.push_str("  key040: other\n");
            }
            _ => {
                before.push_str(&line);
                after.push_str(&line);
            }
        }
    }
    (before, after)
}

struct Opened<'a> {
    cx: VisualTestContext,
    diff: Entity<DiffEditor>,
    original: Entity<EditorState>,
    modified: Entity<EditorState>,
    _held: std::marker::PhantomData<&'a ()>,
}

impl Opened<'_> {
    /// Draw what changed, and the frame after it.
    fn frame(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| {
            window.refresh();
            window.simulate_next_frame(cx);
        });
        self.cx.run_until_parked();
    }

    fn editor(&self, side: usize) -> &Entity<EditorState> {
        if side == ORIGINAL {
            &self.original
        } else {
            &self.modified
        }
    }

    /// Where the text an editor shows has `needle`.
    fn offset(&mut self, side: usize, needle: &str) -> usize {
        let text = self
            .editor(side)
            .read_with(&self.cx, |state, _| state.value());
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} is shown"))
    }

    /// The middle of the row a character stands in, at the character's left edge.
    fn place(&mut self, side: usize, offset: usize) -> Point<Pixels> {
        self.editor(side).read_with(&self.cx, |state, _| {
            let bounds = state
                .range_to_bounds(&(offset..offset))
                .expect("the character is laid out");
            point(bounds.left() + px(1.), bounds.top() + px(9.))
        })
    }

    fn click(&mut self, at: Point<Pixels>) {
        self.cx.simulate_click(at, Modifiers::none());
        self.frame();
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.frame();
    }

    fn selection(&mut self, side: usize) -> (std::ops::Range<usize>, usize) {
        self.editor(side).read_with(&self.cx, |state, _| {
            (state.selected_range(), state.cursor())
        })
    }

    fn scrolled(&mut self, side: usize) -> Point<Pixels> {
        self.editor(side)
            .read_with(&self.cx, |state, _| state.scroll_offset())
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }
}

fn open<'a>(
    mode: DiffMode,
    look: DiffLook,
    size: (f32, f32),
    cx: &'a mut TestAppContext,
) -> Opened<'a> {
    open_texts(texts(), mode, look, size, cx)
}

fn open_texts<'a>(
    (before, after): (String, String),
    mode: DiffMode,
    look: DiffLook,
    (width, height): (f32, f32),
    cx: &'a mut TestAppContext,
) -> Opened<'a> {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let window = cx.add_window(move |_, cx| {
        let diff = cx.new(|_| DiffEditor::computed(&before, &after, mode).with_look(look));
        Scene { diff }
    });
    let diff = window.read_with(cx, |scene, _| scene.diff.clone()).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(width), px(height)));
    cx.run_until_parked();
    // The editors are made when the comparison is first drawn, and laid out in the next frame.
    for _ in 0..3 {
        cx.update(|window, cx| {
            window.refresh();
            window.simulate_next_frame(cx);
        });
        cx.run_until_parked();
    }
    let (original, modified) = diff
        .read_with(&cx, |diff, _| diff.editors())
        .expect("the editors are there");
    let mut opened = Opened {
        cx,
        diff,
        original,
        modified,
        _held: std::marker::PhantomData,
    };
    opened.frame();
    opened
}

#[gpui::test]
fn a_text_of_a_comparison_has_a_cursor_and_a_selection_and_is_copied(cx: &mut TestAppContext) {
    let (before, after) = texts();
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 600.), cx);
    // Unchanged stretches are folded away: the editors hold fewer lines than the texts.
    let shown = view.modified.read_with(&view.cx, |state, _| state.value());
    assert!(shown.lines().count() < after.lines().count());
    assert!(!shown.contains("key020"));

    // A click puts the cursor of the changed text where it was made.
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    assert_eq!(view.selection(MODIFIED), (word..word, word));
    // The keys of an editor move it and select; the text cannot be changed.
    view.keys("shift-right shift-right shift-right shift-right shift-right shift-right");
    assert_eq!(view.selection(MODIFIED).0, word..word + 6);
    view.keys("x backspace delete enter");
    assert_eq!(
        view.modified.read_with(&view.cx, |state, _| state.value()),
        shown
    );
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    let all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    view.keys(copy);
    assert_eq!(view.clipboard().as_deref(), Some("key003"));
    // Everything selected is the whole text, with the lines that are folded away.
    view.keys(all);
    view.keys(copy);
    assert_eq!(view.clipboard().as_deref(), Some(after.as_str()));
    // A selection over a folded stretch takes its lines along.
    let (from, to) = (
        view.offset(MODIFIED, "key008"),
        view.offset(MODIFIED, "key037"),
    );
    let (from, to) = (view.place(MODIFIED, from), view.place(MODIFIED, to));
    view.click(from);
    view.cx
        .simulate_mouse_down(to, MouseButton::Left, Modifiers::shift());
    view.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::shift());
    view.frame();
    view.keys(copy);
    let copied = view.clipboard().expect("something was copied");
    assert!(
        copied.starts_with("key008: value 56\n  key009"),
        "{copied:?}"
    );
    assert!(copied.contains("key020"));
    assert!(copied.ends_with("  "), "{copied:?}");

    // The original has a cursor of its own.
    let word = view.offset(ORIGINAL, "key002");
    let at = view.place(ORIGINAL, word);
    view.click(at);
    view.keys("shift-end");
    view.keys(copy);
    assert_eq!(view.clipboard().as_deref(), Some("key002: value 14"));
    // Nothing selected, the cursor's line is copied with its end.
    view.keys("home");
    view.keys(copy);
    assert_eq!(view.clipboard().as_deref(), Some("  key002: value 14\n"));
    view.keys(all);
    view.keys(copy);
    assert_eq!(view.clipboard().as_deref(), Some(before.as_str()));
}

#[gpui::test]
fn the_texts_of_a_comparison_scroll_together_and_a_folded_stretch_opens(cx: &mut TestAppContext) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 240.), cx);
    // Down in the changed text: the original follows.
    view.modified.update(&mut view.cx, |state, cx| {
        state.set_scroll_offset(point(px(0.), px(-72.)), cx)
    });
    view.frame();
    view.frame();
    assert_eq!(view.scrolled(MODIFIED).y, px(-72.));
    assert_eq!(view.scrolled(ORIGINAL).y, px(-72.));
    // Sideways in the original: the changed text follows.
    view.original.update(&mut view.cx, |state, cx| {
        state.set_scroll_offset(point(px(-150.), px(-36.)), cx)
    });
    view.frame();
    view.frame();
    assert_eq!(view.scrolled(ORIGINAL), point(px(-150.), px(-36.)));
    assert_eq!(view.scrolled(MODIFIED), point(px(-150.), px(-36.)));
    view.modified.update(&mut view.cx, |state, cx| {
        state.set_scroll_offset(point(px(0.), px(0.)), cx)
    });
    view.frame();
    view.frame();
    assert_eq!(view.scrolled(ORIGINAL), point(px(0.), px(0.)));

    // The bar of a folded stretch stands in the row above the line after it; a click on
    // its arrows opens the stretch.
    let rows = |view: &mut Opened| {
        view.diff
            .read_with(&view.cx, |diff, _| diff.row_count(DiffMode::SideBySide))
            .unwrap()
    };
    let folded = rows(&mut view);
    let after_fold = view.offset(MODIFIED, "  key037");
    let below = view.place(MODIFIED, after_fold);
    let left = view
        .modified
        .read_with(&view.cx, |state, _| state.input_bounds().left());
    view.click(point(left + px(20.), below.y - px(18.)));
    let unfolded = rows(&mut view);
    assert!(unfolded > folded, "{folded} rows, then {unfolded}");
    let shown = view.modified.read_with(&view.cx, |state, _| state.value());
    assert!(shown.contains("key020"));
}

#[gpui::test]
fn the_sliders_of_a_comparison_show_under_the_pointer_and_scroll_when_dragged(
    cx: &mut TestAppContext,
) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 240.), cx);
    let shown = |view: &mut Opened, side: usize| {
        view.diff
            .read_with(&view.cx, |diff, _| diff.sliders_shown(side))
    };
    // Laid out, an editor shows its sliders for half a second.
    assert!(shown(&mut view, MODIFIED));
    std::thread::sleep(Duration::from_millis(600));
    view.frame();
    assert!(!shown(&mut view, MODIFIED));
    assert!(!shown(&mut view, ORIGINAL));

    // The pointer over the changed text brings its sliders, not the original's.
    // Where the letters of the changed text start.
    let text_left = view.place(MODIFIED, 0).x - px(1.);
    // The changed text's editor is the right half of the window.
    let (right, bottom) = (px(1100.), px(240.));
    let bounds = view
        .modified
        .read_with(&view.cx, |state, _| state.input_bounds());
    let inside = point(bounds.left() + px(200.), bounds.top() + px(100.));
    view.cx.simulate_mouse_move(inside, None, Modifiers::none());
    view.frame();
    assert!(shown(&mut view, MODIFIED));
    assert!(!shown(&mut view, ORIGINAL));

    // The slider at the right edge is as high as the share of the text that shows; dragged
    // down, it scrolls both texts by what it moved over.
    let (content, viewport) = view
        .diff
        .read_with(&view.cx, |diff, _| diff.scroll_range(MODIFIED))
        .expect("the editor told how far it scrolls");
    let visible = f32::from(bottom);
    let further = f32::from(content.height - viewport.height);
    assert!(further > 0.);
    let bar = slider(visible, 0., visible + further, 0.);
    assert!(bar.needed);
    let grip = point(right - px(7.), px(bar.size / 2.));
    view.cx.simulate_mouse_move(grip, None, Modifiers::none());
    view.cx
        .simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    view.frame();
    let to = point(grip.x, grip.y + px(30.));
    view.cx
        .simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    view.frame();
    view.frame();
    let expected = px(-bar.scrolled_for_drag(30.));
    assert!(expected < px(0.));
    assert_eq!(view.scrolled(MODIFIED).y, expected);
    assert_eq!(view.scrolled(ORIGINAL).y, expected);
    view.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    view.frame();
    // A press beside the slider brings its middle there.
    let beside = point(grip.x, bottom - px(20.));
    view.cx
        .simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
    view.frame();
    view.cx
        .simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
    view.frame();
    view.frame();
    let expected = px(-bar.scrolled_for_middle(visible - 20.));
    assert_eq!(view.scrolled(MODIFIED).y, expected);
    assert_eq!(view.scrolled(ORIGINAL).y, expected);

    // The slider under the text scrolls it sideways.
    let wide = f32::from(content.width - viewport.width);
    assert!(wide > 0.);
    let room = f32::from(right - text_left);
    let bar = slider(room, 14., room + wide, 0.);
    assert!(bar.needed);
    let grip = point(text_left + px(bar.size / 2.), bottom - px(6.));
    view.cx.simulate_mouse_move(grip, None, Modifiers::none());
    view.cx
        .simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    view.frame();
    let to = point(grip.x + px(40.), grip.y);
    view.cx
        .simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
    view.frame();
    view.frame();
    view.cx
        .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    view.frame();
    let expected = px(-bar.scrolled_for_drag(40.));
    assert!(expected < px(0.));
    assert_eq!(view.scrolled(MODIFIED).x, expected);
    assert_eq!(view.scrolled(ORIGINAL).x, expected);
}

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

struct DialogScene {
    dialog: Entity<CompareDialog>,
}

impl Render for DialogScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().relative().child(self.dialog.clone())
    }
}

/// Sixty lines: the third is indented further in the second text, the fiftieth is another.
fn dialog_texts() -> (String, String) {
    let (mut before, mut after) = (String::new(), String::new());
    for n in 1..=60 {
        let line = format!("key{n:03}: value {}\n", n * 7);
        before.push_str(&line);
        match n {
            3 => after.push_str("    key003: value 21\n"),
            50 => after.push_str("key050: other\n"),
            _ => after.push_str(&line),
        }
    }
    (before, after)
}

#[gpui::test]
fn the_compare_dialog_shows_its_texts_in_two_editors_beside_an_overview_ruler(
    cx: &mut TestAppContext,
) {
    allow_backend_threads(cx);
    let scratch = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
    options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
    let backend = runtime
        .block_on(Backend::start(options))
        .expect("the backend starts");
    cx.update(|cx| {
        init_ui(&backend, cx);
    });
    let (before, after) = dialog_texts();
    let side = |label: &str, text: &str| CompareText {
        label: label.into(),
        text: text.into(),
        remote: None,
    };
    let (first, second) = (side("one", &before), side("two", &after));
    let window = cx.add_window(move |window, cx| {
        let dialog = open_compare_dialog(backend, Rc::new(Nothing), first, window, cx);
        dialog.update(cx, |dialog, cx| dialog.compare_with(second, cx));
        DialogScene { dialog }
    });
    let dialog = window
        .read_with(cx, |scene, _| scene.dialog.clone())
        .unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    // The texts are prepared off the window's thread; the editors come with the frame after.
    let mut found = None;
    for _ in 0..300 {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.simulate_next_frame(cx);
        });
        found = dialog
            .read_with(&cx, |dialog, _| dialog.diff())
            .and_then(|diff| {
                let editors = diff.read_with(&cx, |diff, _| diff.editors())?;
                Some((diff, editors))
            });
        if found.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (diff, (original, modified)) = found.expect("the dialog compares its two texts");
    let mut view = Opened {
        cx,
        diff,
        original,
        modified,
        _held: std::marker::PhantomData,
    };
    view.frame();
    view.frame();

    // Two editors side by side, and the ruler of the changes at the right of both.
    let inline = |view: &mut Opened| view.diff.read_with(&view.cx, |diff, _| diff.is_inline());
    let left_of = |view: &mut Opened, side: usize| {
        view.editor(side)
            .read_with(&view.cx, |state, _| state.input_bounds().left())
    };
    assert!(!inline(&mut view));
    let ruler = view
        .cx
        .debug_bounds("diff-overview")
        .expect("the overview ruler is drawn");
    assert_eq!(ruler.size.width, px(30.));
    let (first_left, second_left) = (left_of(&mut view, ORIGINAL), left_of(&mut view, MODIFIED));
    assert!(first_left < second_left && second_left < ruler.left());
    // The texts are the ones compared: the original's third line stands at the margin.
    assert!(
        view.original
            .read_with(&view.cx, |state, _| state.value())
            .contains("\nkey003: value 21\n")
    );

    // Both lines differ: F7 lays the list of the first change over the texts, Escape takes
    // it away again.
    let line = view.offset(MODIFIED, "key048");
    let at = view.place(MODIFIED, line);
    view.click(at);
    view.keys("ctrl-home");
    view.keys("f7");
    assert_eq!(
        view.diff.read_with(&view.cx, |diff, _| diff.review_at()),
        Some((0, 0))
    );
    view.keys("escape");
    assert_eq!(
        view.diff.read_with(&view.cx, |diff, _| diff.review_at()),
        None
    );
    assert!(
        view.cx.debug_bounds("compare-view").is_some(),
        "the dialog stays"
    );

    // "Inline" puts both texts into one column, with the ruler beside it.
    let group = view
        .cx
        .debug_bounds("compare-view")
        .expect("the two views are offered");
    view.click(point(
        group.left() + group.size.width * 0.75,
        group.center().y,
    ));
    view.frame();
    assert!(inline(&mut view));
    assert!(left_of(&mut view, MODIFIED) < second_left);
    assert!(view.cx.debug_bounds("diff-overview").is_some());

    // "Ignore whitespace": the line that is only indented further is no change any more.
    let switch = view
        .cx
        .debug_bounds("compare-ignore-whitespace")
        .expect("the switch is drawn");
    view.click(switch.center());
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(10));
        view.frame();
    }
    let shown = view.modified.read_with(&view.cx, |state, _| state.value());
    assert!(
        !shown.contains("key003"),
        "the unchanged start is folded away"
    );
    // The one change left is the one group of the list.
    let line = view.offset(MODIFIED, "key048");
    let at = view.place(MODIFIED, line);
    view.click(at);
    view.keys("f7");
    let header = view
        .diff
        .read_with(&view.cx, |diff, _| diff.review_header());
    assert_eq!(header.as_deref(), Some("1/1: @@ -50,1 +50,1 @@"));
    view.keys("f7");
    assert_eq!(
        view.diff.read_with(&view.cx, |diff, _| diff.review_at()),
        Some((0, 0)),
        "one group has no next"
    );
    drop(view);
    drop(runtime);
}

/// F7 opens the Accessible Diff Viewer at the group of changes the cursor is in or before
/// and goes on to the next one, Shift+F7 goes back; the arrows walk its lines, Enter shows
/// the line walked to in its text, and Escape closes it.
#[gpui::test]
fn f7_opens_the_accessible_diff_viewer_of_a_comparison(cx: &mut TestAppContext) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 600.), cx);
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    let shown = |view: &mut Opened| {
        view.diff
            .read_with(&view.cx, |diff, _| (diff.review_at(), diff.review_header()))
    };
    assert_eq!(shown(&mut view), (None, None));
    view.keys("f7");
    assert_eq!(
        shown(&mut view),
        (Some((0, 0)), Some("1/2: @@ -6,1 +6,1 @@".to_owned()))
    );
    assert!(view.cx.debug_bounds("diff-review").is_some());
    view.keys("f7");
    assert_eq!(
        shown(&mut view),
        (Some((1, 0)), Some("2/2: @@ -41,1 +41,1 @@".to_owned()))
    );
    // Around the ends, forwards and back.
    view.keys("f7");
    assert_eq!(shown(&mut view).0, Some((0, 0)));
    view.keys("shift-f7");
    assert_eq!(shown(&mut view).0, Some((1, 0)));
    // The lines of the group: its header, three unchanged ones, the one taken out, the
    // one put in, three more. The cursor of the changed text goes along.
    view.keys("down down down down");
    assert_eq!(shown(&mut view).0, Some((1, 4)));
    let changed = view.offset(MODIFIED, "  key040: other");
    assert_eq!(view.selection(MODIFIED).1, changed);
    view.keys("down down down down down down down down down");
    assert_eq!(shown(&mut view).0, Some((1, 8)), "the last line is the end");
    view.keys("up up up up");
    assert_eq!(shown(&mut view).0, Some((1, 4)));
    // Enter: the line taken out is shown in the original, which has the keys.
    view.keys("enter");
    assert_eq!(shown(&mut view).0, None);
    let taken = view.offset(ORIGINAL, "  key040: value");
    assert_eq!(view.selection(ORIGINAL).1, taken);
    view.keys("shift-right");
    assert_eq!(view.selection(ORIGINAL).0, taken..taken + 1);
    // Shift+F7 opens it one group before the one of the cursor; Escape closes it, and the
    // changed text has the keys.
    view.keys("shift-f7");
    assert_eq!(shown(&mut view).0, Some((0, 0)));
    view.keys("escape");
    assert_eq!(shown(&mut view).0, None);
    view.keys("shift-right");
    assert_eq!(view.selection(MODIFIED).0, changed..changed + 1);
}

#[gpui::test]
fn ctrl_f_finds_a_text_in_a_comparison(cx: &mut TestAppContext) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 600.), cx);
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    let find = if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    view.keys(find);
    // The bar opens over the text with the focus, looking for the word the cursor is on.
    let open = |view: &mut Opened| view.diff.read_with(&view.cx, |diff, _| diff.find_open());
    assert_eq!(open(&mut view), Some(MODIFIED));
    assert_eq!(view.selection(MODIFIED).0, word..word + 6);
    // What is typed replaces it, and the first match is selected; the case does not count.
    view.cx.simulate_input("VALUE");
    view.frame();
    let text = view.modified.read_with(&view.cx, |state, _| state.value());
    let matches: Vec<usize> = text.match_indices("value").map(|(at, _)| at).collect();
    assert!(matches.len() > 3);
    assert_eq!(view.selection(MODIFIED).0, matches[0]..matches[0] + 5);
    // Enter and F3 go on, Shift with them goes back, around the ends.
    view.keys("enter");
    assert_eq!(view.selection(MODIFIED).0, matches[1]..matches[1] + 5);
    view.keys("f3");
    assert_eq!(view.selection(MODIFIED).0, matches[2]..matches[2] + 5);
    view.keys("shift-enter");
    view.keys("shift-f3");
    assert_eq!(view.selection(MODIFIED).0, matches[0]..matches[0] + 5);
    view.keys("shift-enter");
    let last = matches[matches.len() - 1];
    assert_eq!(view.selection(MODIFIED).0, last..last + 5);
    // Escape closes the bar; the match stays selected and the text has the keys again.
    view.keys("escape");
    assert_eq!(open(&mut view), None);
    view.keys("shift-right");
    assert_eq!(view.selection(MODIFIED).0, last..last + 6);
    // F3 still goes on with what was looked for.
    view.keys("f3");
    assert_eq!(view.selection(MODIFIED).0, matches[0]..matches[0] + 5);
}

/// The switches of the find: Alt+C looks for the letters as they are typed, Alt+W for whole
/// words, and the two buttons in the field do the same.
#[gpui::test]
fn the_switches_of_the_find_narrow_what_a_comparison_finds(cx: &mut TestAppContext) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 600.), cx);
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    let mac = cfg!(target_os = "macos");
    view.keys(if mac { "cmd-f" } else { "ctrl-f" });
    view.cx.simulate_input("KEY");
    view.frame();
    let found = |view: &mut Opened| {
        view.modified
            .read_with(&view.cx, |state, _| state.search_session().matcher.len())
    };
    let switches = |view: &mut Opened| {
        view.diff
            .read_with(&view.cx, |diff, _| diff.find_switches(MODIFIED))
    };
    let all = found(&mut view);
    assert!(all > 3, "the case does not count until it is asked for");
    let (case, whole) = if mac {
        ("ctrl-cmd-c", "ctrl-cmd-w")
    } else {
        ("alt-c", "alt-w")
    };
    view.keys(case);
    assert!(switches(&mut view).match_case);
    assert_eq!(found(&mut view), 0, "no line holds KEY in capitals");
    view.keys(case);
    assert!(!switches(&mut view).match_case);
    assert_eq!(found(&mut view), all);
    // "key" is a part of a word in every line, and a word of its own in none.
    view.keys(whole);
    assert!(switches(&mut view).whole_word);
    assert_eq!(found(&mut view), 0);
    let button = |view: &mut Opened, name: &'static str| {
        view.cx
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("{name} is drawn"))
            .center()
    };
    let word_button = button(&mut view, "diff-find-word");
    view.click(word_button);
    assert!(!switches(&mut view).whole_word);
    assert_eq!(found(&mut view), all);
    let case_button = button(&mut view, "diff-find-case");
    view.click(case_button);
    assert!(switches(&mut view).match_case);
    assert_eq!(found(&mut view), 0);
    // The switches belong to the text: the original's are its own.
    let other = view
        .diff
        .read_with(&view.cx, |diff, _| diff.find_switches(ORIGINAL));
    assert!(!other.match_case && !other.whole_word);
}

/// Ctrl+Shift+\ goes from a bracket to the one it is paired with, and from inside a pair to
/// the bracket that closes it.
#[gpui::test]
fn ctrl_shift_backslash_jumps_to_the_bracket_in_a_comparison(cx: &mut TestAppContext) {
    let before = "fn a(b: [u8; 2]) {\n    c(d)\n}\n".to_owned();
    let after = "fn a(b: [u8; 2]) {\n    c(eee)\n}\n".to_owned();
    let mut view = open_texts(
        (before, after),
        DiffMode::SideBySide,
        DiffLook::GIT,
        (1100., 600.),
        cx,
    );
    let jump = if cfg!(target_os = "macos") {
        "cmd-shift-\\"
    } else {
        "ctrl-shift-\\"
    };
    let (open, close) = (view.offset(MODIFIED, "{"), view.offset(MODIFIED, "}"));
    let start = view.place(MODIFIED, 0);
    view.click(start);
    // After the bracket that ends the first line: to the one that closes it, and back.
    view.keys("end");
    assert_eq!(view.selection(MODIFIED).1, open + 1);
    view.keys(jump);
    assert_eq!(view.selection(MODIFIED).1, close);
    view.keys(jump);
    assert_eq!(view.selection(MODIFIED).1, open);
    // After the bracket that ends the second line: to the one it closes.
    let (inner_open, inner_close) = (
        view.offset(MODIFIED, "(eee"),
        view.offset(MODIFIED, "eee") + 3,
    );
    view.keys("down");
    assert_eq!(view.selection(MODIFIED).1, inner_close + 1);
    view.keys(jump);
    assert_eq!(view.selection(MODIFIED).1, inner_open);
    // Inside a pair, at none of its brackets: to the bracket that closes it.
    view.keys("right right");
    assert_eq!(view.selection(MODIFIED).1, inner_open + 2);
    view.keys(jump);
    assert_eq!(view.selection(MODIFIED).1, inner_close);
    // The original text has brackets of its own.
    let start = view.place(ORIGINAL, 0);
    view.click(start);
    view.keys("home right right right right right right right right right right");
    assert_eq!(view.selection(ORIGINAL).1, view.offset(ORIGINAL, "u8") + 1);
    view.keys(jump);
    assert_eq!(view.selection(ORIGINAL).1, view.offset(ORIGINAL, "]"));
}

/// Ctrl+G opens Go to Line over the text with the keyboard: the line typed is shown while
/// one types, Enter goes there, and Escape leaves the text where it was.
#[gpui::test]
fn ctrl_g_goes_to_a_line_of_a_comparison(cx: &mut TestAppContext) {
    // A low window: the lines shown do not all fit in it.
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 220.), cx);
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    let says = |view: &mut Opened| {
        view.diff.read_with(&view.cx, |diff, _| {
            diff.goto_line_open()
                .map(|(side, says)| (side, says.to_owned()))
        })
    };
    assert_eq!(says(&mut view), None);
    let before = view.scrolled(MODIFIED);
    view.keys("ctrl-g");
    let (side, said) = says(&mut view).expect("Go to Line is open");
    assert_eq!(side, MODIFIED);
    assert!(said.contains("82"), "the text has 82 lines: {said}");
    // Line 41 is the changed line: it comes into the middle of the view while one types.
    view.cx.simulate_input("41");
    view.frame();
    let (_, said) = says(&mut view).expect("Go to Line is open");
    assert!(said.contains("line 41"), "{said}");
    let shown = view.scrolled(MODIFIED);
    assert!(shown.y < before.y, "the line was scrolled to");
    assert_eq!(view.scrolled(ORIGINAL), shown, "and the other text with it");
    assert_eq!(
        view.selection(MODIFIED).1,
        word,
        "the cursor waits for Enter"
    );
    // Escape: back where the text was.
    view.keys("escape");
    assert_eq!(says(&mut view), None);
    assert_eq!(view.scrolled(MODIFIED), before);
    assert_eq!(view.selection(MODIFIED).1, word);
    // Enter: the cursor goes to the line, at the column typed, and the text has the keys.
    view.keys("ctrl-g");
    view.cx.simulate_input("41:3");
    view.frame();
    view.keys("enter");
    assert_eq!(says(&mut view), None);
    let line = view.offset(MODIFIED, "  key040: other");
    assert_eq!(view.selection(MODIFIED).1, line + 2);
    view.keys("shift-right");
    assert_eq!(view.selection(MODIFIED).0, line + 2..line + 3);
    // A line that is folded away: the cursor lands at the end of the last line before it.
    view.keys("ctrl-g");
    view.cx.simulate_input("20");
    view.frame();
    view.keys("enter");
    let text = view.modified.read_with(&view.cx, |state, _| state.value());
    let cursor = view.selection(MODIFIED).1;
    assert!(!text.contains("key019"), "line 20 is folded away");
    assert_eq!(text[cursor..].chars().next(), Some('\n'));
    let landed = text[..cursor].rsplit('\n').next().unwrap_or_default();
    let number: usize = landed
        .trim_start()
        .strip_prefix("key")
        .and_then(|rest| rest.get(..3))
        .and_then(|digits| digits.parse().ok())
        .expect("a line of the text");
    assert!(number < 19, "{landed}");
}

/// Typing in a text of a comparison, and deleting, cutting and pasting, change nothing; the
/// editor says so beside the cursor until the cursor moves, Escape is pressed or the text
/// loses the keyboard.
#[gpui::test]
fn typing_in_a_comparison_says_that_the_text_is_read_only(cx: &mut TestAppContext) {
    let mut view = open(DiffMode::SideBySide, DiffLook::GIT, (1100., 600.), cx);
    let word = view.offset(MODIFIED, "key003");
    let at = view.place(MODIFIED, word);
    view.click(at);
    let said = |view: &mut Opened| {
        view.diff
            .read_with(&view.cx, |diff, _| diff.read_only_message())
    };
    let text = view.modified.read_with(&view.cx, |state, _| state.value());
    assert_eq!(said(&mut view), None);
    view.cx.simulate_input("x");
    view.frame();
    assert_eq!(said(&mut view), Some(MODIFIED));
    // It stands over the cursor's row, its left edge at the cursor.
    let message = view
        .cx
        .debug_bounds("diff-read-only-message")
        .expect("the message is drawn");
    assert!(
        (message.left() - (at.x - px(1.))).abs() < px(1.5),
        "{message:?}"
    );
    assert!(
        (message.bottom() - (at.y - px(9.))).abs() < px(2.5),
        "{message:?}"
    );
    // The cursor moves: it goes.
    view.keys("right");
    assert_eq!(said(&mut view), None);
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    let cut = if cfg!(target_os = "macos") {
        "cmd-x"
    } else {
        "ctrl-x"
    };
    for keys in ["backspace", "delete", "enter", "space", paste, cut] {
        view.keys(keys);
        assert_eq!(said(&mut view), Some(MODIFIED), "{keys}");
        view.keys("escape");
        assert_eq!(said(&mut view), None, "Escape after {keys}");
    }
    // Keys that put nothing in say nothing.
    for keys in ["down", "shift-left", "f3"] {
        view.keys(keys);
        assert_eq!(said(&mut view), None, "{keys}");
    }
    // The text loses the keyboard: it goes.
    view.keys("backspace");
    assert_eq!(said(&mut view), Some(MODIFIED));
    view.keys(if cfg!(target_os = "macos") {
        "cmd-f"
    } else {
        "ctrl-f"
    });
    assert_eq!(said(&mut view), None);
    assert_eq!(
        view.modified.read_with(&view.cx, |state, _| state.value()),
        text
    );
}
